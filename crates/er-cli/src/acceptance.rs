//! er-cli acceptance-report: fold the acceptance evidence into one report.
//!
//! The acceptance engineer runs three things on one machine: doctor (what can
//! this box actually do), selftest (does a full loopback session work) and the
//! two-node drill (does a real control plane + real daemons carry a session).
//! This module does **not** probe anything itself: it takes the three artifacts
//! of a run and folds them into one Markdown + JSON report with an explicit
//! verdict, so a reviewer never has to read three logs and a shell script.
//!
//! Two rules keep the report honest:
//!
//! * A section that has no artifact is reported as SKIPPED with the reason
//!   (no drill directory, --no-doctor, ...) — never as a pass.
//! * Cross-network acceptance (two physical devices behind two NATs) cannot be
//!   produced on one machine. It is always SKIPPED here and points at
//!   docs/operations/cross-network-acceptance.md; loopback evidence is never
//!   allowed to stand in for it.
//!
//! Everything that turns evidence into rows, tables and a verdict is pure and
//! unit-tested against fixed inputs; only collect_environment shells out.

use crate::doctor::{self, Check, DoctorReport, Status};
use er_agent::selftest::SelftestReport;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// Value of the JSON "schema" field; a consumer must reject anything else.
pub const SCHEMA_NAME: &str = "easyremote.acceptance-report";
/// Schema revision of the JSON document.
pub const SCHEMA_VERSION: u32 = 1;

/// Why the cross-network section is never filled in by this command.
pub const CROSS_NETWORK_REASON: &str = "需要两台物理设备分别位于不同网络（真实公网/NAT 穿越与中继降级）；\
本命令只聚合单机证据，回环或同机双进程的结果不能替代跨网结论";

/// Manual the cross-network section points at.
pub const CROSS_NETWORK_MANUAL: &str = "docs/operations/cross-network-acceptance.md";

/// File name the drill writes its machine-readable summary to.
pub const DRILL_ARTIFACT: &str = "drill.json";

// ---------------------------------------------------------------------------
// Evidence carriers
// ---------------------------------------------------------------------------

/// Machine fingerprint, so a report can be tied to the box that produced it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Machine {
    pub hostname: String,
    pub platform: String,
    pub os: String,
    pub cpu: String,
    pub toolchain: String,
}

/// Where the report came from: commit, branch and whether the tree was dirty.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitState {
    pub repo: String,
    pub commit: String,
    pub commit_short: String,
    pub subject: String,
    pub branch: String,
    pub dirty: bool,
}

/// Everything that identifies the run.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Environment {
    pub generated_at_utc: String,
    pub generated_at_local: String,
    pub version: String,
    pub machine: Machine,
    pub git: GitState,
}

/// A section that may or may not have evidence. Skipped always carries why.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Section<T> {
    Collected { data: T },
    Skipped { reason: String },
}

impl<T> Section<T> {
    pub fn collected(data: T) -> Self {
        Section::Collected { data }
    }

    pub fn skipped(reason: impl Into<String>) -> Self {
        Section::Skipped {
            reason: reason.into(),
        }
    }

    pub fn data(&self) -> Option<&T> {
        match self {
            Section::Collected { data } => Some(data),
            Section::Skipped { .. } => None,
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Section::Skipped { reason } => Some(reason.as_str()),
            Section::Collected { .. } => None,
        }
    }
}

/// Key numbers of one two-node drill run, as written by scripts/drill_two_hosts.sh.
///
/// Every field is #[serde(default)]: an older drill artifact must degrade into
/// "unknown"/zero rather than fail the whole report, and a zero is then visible
/// as a failed assertion instead of being silently dropped.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DrillEvidence {
    #[serde(default)]
    pub schema: u32,
    #[serde(default)]
    pub run_dir: String,
    #[serde(default)]
    pub generated_at: String,
    /// "single-machine-two-process" today; "two-physical-hosts" for a real run.
    #[serde(default)]
    pub topology: String,
    #[serde(default)]
    pub host_address: String,
    #[serde(default)]
    pub controller_address: String,
    #[serde(default)]
    pub address_note: String,
    #[serde(default)]
    pub control_plane: String,
    #[serde(default)]
    pub relay: String,
    /// "direct P2P" or "relay" as reported by the controller.
    #[serde(default)]
    pub path_kind: String,
    #[serde(default)]
    pub frames_decoded: u32,
    #[serde(default)]
    pub expected_frames: u32,
    #[serde(default)]
    pub host_frames_sent: u32,
    #[serde(default)]
    pub rtt_ms: Option<f64>,
    #[serde(default)]
    pub capture_source: String,
    #[serde(default)]
    pub capture_fallback: Option<String>,
    #[serde(default)]
    pub file_bytes: u64,
    #[serde(default)]
    pub file_sha256_sent: String,
    #[serde(default)]
    pub file_sha256_received: String,
    #[serde(default)]
    pub file_verified: bool,
    #[serde(default)]
    pub file_host_path: String,
    #[serde(default)]
    pub clipboard_updates: u32,
    #[serde(default)]
    pub clipboard_applied: u32,
    #[serde(default)]
    pub clipboard_text_bytes: u32,
    #[serde(default)]
    pub session_closed_by: String,
    /// "PASS"/"FAIL" as decided by the drill script's own assertions.
    #[serde(default)]
    pub result: String,
}

/// The folded report.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub environment: Environment,
    pub doctor: Section<DoctorReport>,
    pub selftest: Section<SelftestReport>,
    pub drill: Section<DrillEvidence>,
}

// ---------------------------------------------------------------------------
// Verdicts
// ---------------------------------------------------------------------------

/// Local verdict; cross-network never participates (it is always skipped here).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalVerdict {
    Pass,
    Incomplete,
    Fail,
}

impl LocalVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            LocalVerdict::Pass => "PASS",
            LocalVerdict::Incomplete => "INCOMPLETE",
            LocalVerdict::Fail => "FAIL",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemStatus {
    Pass,
    Fail,
    Skip,
}

impl ItemStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ItemStatus::Pass => "PASS",
            ItemStatus::Fail => "FAIL",
            ItemStatus::Skip => "SKIPPED",
        }
    }
}

/// One line of the overview table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub name: &'static str,
    pub status: ItemStatus,
    pub detail: String,
}

impl Item {
    fn pass(name: &'static str, detail: impl Into<String>) -> Self {
        Item {
            name,
            status: ItemStatus::Pass,
            detail: detail.into(),
        }
    }

    fn fail(name: &'static str, detail: impl Into<String>) -> Self {
        Item {
            name,
            status: ItemStatus::Fail,
            detail: detail.into(),
        }
    }

    fn skip(name: &'static str, reason: &str) -> Self {
        Item {
            name,
            status: ItemStatus::Skip,
            detail: reason.to_string(),
        }
    }
}

fn ms(value: f64) -> String {
    format!("{value:.2} ms")
}

fn sha_verdict(received: &str, verified: bool) -> &'static str {
    if verified {
        "sha256 一致"
    } else if !received.is_empty() {
        "sha256 不一致"
    } else {
        "sha256 未校验"
    }
}

/// doctor: a single error check is a failure; warnings are informative only.
pub fn doctor_item(section: &Section<DoctorReport>) -> Item {
    let Some(data) = section.data() else {
        return Item::skip("doctor", section.reason().unwrap_or("无 doctor 产物"));
    };
    let summary = data.summary;
    let counts = format!(
        "{} 项：{} ok / {} warn / {} error",
        data.checks.len(),
        summary.ok,
        summary.warn,
        summary.error
    );
    if summary.error > 0 {
        let failed: Vec<String> = data
            .checks
            .iter()
            .filter(|check| check.status == Status::Error)
            .map(|check| check.name.clone())
            .collect();
        Item::fail("doctor", format!("{counts}（error: {}）", failed.join(", ")))
    } else {
        Item::pass("doctor", counts)
    }
}

/// selftest: needs both a completed handshake and a verified file transfer.
pub fn selftest_item(section: &Section<SelftestReport>) -> Item {
    let Some(data) = section.data() else {
        return Item::skip("selftest", section.reason().unwrap_or("无 selftest 产物"));
    };
    let detail = format!(
        "握手 {} ms；视频 {} 帧；文件 {} 字节（{}）；回环 rtt {}",
        data.handshake_ms,
        data.video_frames,
        data.file_bytes,
        if data.file_verified {
            "sha256 一致"
        } else {
            "sha256 不一致"
        },
        ms(data.rtt_us as f64 / 1000.0)
    );
    let mut problems = Vec::new();
    if !data.handshake_ok {
        problems.push("Noise 握手未完成".to_string());
    }
    if !data.file_verified {
        problems.push("文件校验不一致".to_string());
    }
    if problems.is_empty() {
        Item::pass("selftest", detail)
    } else {
        Item::fail("selftest", format!("{detail}；问题：{}", problems.join("；")))
    }
}

/// drill: the script's own verdict plus every assertion this fold can re-check.
pub fn drill_item(section: &Section<DrillEvidence>) -> Item {
    let Some(data) = section.data() else {
        return Item::skip("双机演练", section.reason().unwrap_or("无演练产物"));
    };
    let path_kind = if data.path_kind.is_empty() {
        "未记录路径"
    } else {
        data.path_kind.as_str()
    };
    let rtt = data.rtt_ms.map(ms).unwrap_or_else(|| "n/a".to_string());
    let detail = format!(
        "{path_kind}；解码 {} 帧（期望 ≥ {}）；rtt {rtt}；文件 {} 字节（{}）；剪贴板 {} 条",
        data.frames_decoded,
        data.expected_frames,
        data.file_bytes,
        sha_verdict(&data.file_sha256_received, data.file_verified),
        data.clipboard_updates
    );
    let mut problems = Vec::new();
    if !data.result.eq_ignore_ascii_case("PASS") {
        problems.push(format!(
            "演练脚本判定为 {}",
            if data.result.is_empty() {
                "空"
            } else {
                data.result.as_str()
            }
        ));
    }
    if data.path_kind.is_empty() {
        problems.push("未记录路径类型".to_string());
    }
    if data.frames_decoded < data.expected_frames {
        problems.push(format!(
            "解码 {} 帧 < 期望 {}",
            data.frames_decoded, data.expected_frames
        ));
    }
    if !data.file_verified {
        problems.push("文件未通过校验".to_string());
    } else if data.file_sha256_sent != data.file_sha256_received {
        problems.push(format!(
            "发送 sha256 {} 与接收 sha256 {} 不一致",
            data.file_sha256_sent, data.file_sha256_received
        ));
    }
    if data.clipboard_updates == 0 {
        problems.push("剪贴板 0 条到达".to_string());
    }
    if problems.is_empty() {
        Item::pass("双机演练", detail)
    } else {
        Item::fail("双机演练", format!("{detail}；问题：{}", problems.join("；")))
    }
}

/// The cross-network row: always skipped, always with the fixed reason.
pub fn cross_network_item() -> Item {
    Item::skip("跨网（两物理设备）", CROSS_NETWORK_REASON)
}

/// All four rows of the overview table, in report order.
pub fn items(report: &Report) -> Vec<Item> {
    vec![
        doctor_item(&report.doctor),
        selftest_item(&report.selftest),
        drill_item(&report.drill),
        cross_network_item(),
    ]
}

/// Fold the three local sections into one verdict.
pub fn local_verdict(report: &Report) -> LocalVerdict {
    let local = [
        doctor_item(&report.doctor),
        selftest_item(&report.selftest),
        drill_item(&report.drill),
    ];
    if local.iter().any(|item| item.status == ItemStatus::Fail) {
        LocalVerdict::Fail
    } else if local.iter().any(|item| item.status == ItemStatus::Skip) {
        LocalVerdict::Incomplete
    } else {
        LocalVerdict::Pass
    }
}

/// Exit code: 0 pass, 1 fail, 2 incomplete (a skipped section is not a pass).
pub fn exit_code(report: &Report) -> i32 {
    match local_verdict(report) {
        LocalVerdict::Pass => 0,
        LocalVerdict::Fail => 1,
        LocalVerdict::Incomplete => 2,
    }
}

/// The one-line verdict a reviewer reads first.
pub fn local_headline(report: &Report) -> String {
    let rows = [
        doctor_item(&report.doctor),
        selftest_item(&report.selftest),
        drill_item(&report.drill),
    ];
    match local_verdict(report) {
        LocalVerdict::Pass => format!(
            "本机验收：PASS（doctor 无 error、selftest 通过、双机演练 PASS：{}）",
            report
                .drill
                .data()
                .map(|drill| drill.path_kind.clone())
                .unwrap_or_default()
        ),
        LocalVerdict::Fail => {
            let failures: Vec<String> = rows
                .iter()
                .filter(|item| item.status == ItemStatus::Fail)
                .map(|item| format!("{}: {}", item.name, item.detail))
                .collect();
            format!("本机验收：FAIL — {}", failures.join("；"))
        }
        LocalVerdict::Incomplete => {
            let skipped: Vec<String> = rows
                .iter()
                .filter(|item| item.status == ItemStatus::Skip)
                .map(|item| format!("{}（{}）", item.name, item.detail))
                .collect();
            format!("本机验收：INCOMPLETE — 跳过 {}", skipped.join("；"))
        }
    }
}

/// The cross-network conclusion line; constant by construction.
pub fn cross_network_headline() -> String {
    format!("跨网验收：SKIPPED — {CROSS_NETWORK_REASON}（手册：{CROSS_NETWORK_MANUAL}）")
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

fn table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let mut out = String::new();
    out.push_str(&format!("| {} |\n", headers.join(" | ")));
    out.push_str(&format!(
        "| {} |\n",
        headers.iter().map(|_| "---").collect::<Vec<_>>().join(" | ")
    ));
    for row in rows {
        out.push_str(&format!("| {} |\n", row.join(" | ")));
    }
    out
}

fn cell(text: &str) -> String {
    // A pipe inside a summary would silently break the table.
    text.replace('|', "\\|").replace('\n', " ")
}

/// Render the whole report as Markdown.
pub fn render_markdown(report: &Report) -> String {
    let env = &report.environment;
    let mut out = String::new();
    out.push_str("# EasyRemote 验收报告\n\n");
    out.push_str(
        "本文件由 er-cli acceptance-report 自动生成，不要手工编辑。所有数字来自本次运行的采集产物；\n\
         没有可用产物的一律标为 SKIPPED 并写明原因，scripts/acceptance.sh 会覆盖写本文件。\n\n",
    );
    out.push_str(&format!(
        "- 生成时间：{}（本地 {}）\n",
        env.generated_at_utc, env.generated_at_local
    ));
    out.push_str(&format!(
        "- 版本：EasyRemote {}（{}）\n",
        env.version, env.machine.platform
    ));
    out.push_str(&format!(
        "- 提交：{} {}{}\n",
        env.git.commit_short,
        env.git.subject,
        if env.git.dirty {
            "（工作区有未提交改动）"
        } else {
            ""
        }
    ));
    out.push_str(&format!("- 分支：{}\n\n", env.git.branch));

    out.push_str("## 总览\n\n");
    let overview: Vec<Vec<String>> = items(report)
        .iter()
        .map(|item| {
            vec![
                cell(item.name),
                item.status.as_str().to_string(),
                cell(&item.detail),
            ]
        })
        .collect();
    out.push_str(&table(&["项", "结果", "依据"], &overview));

    out.push_str("\n## 环境\n\n");
    out.push_str(&table(
        &["项", "值"],
        &[
            vec!["主机".to_string(), cell(&env.machine.hostname)],
            vec!["系统".to_string(), cell(&env.machine.os)],
            vec!["CPU".to_string(), cell(&env.machine.cpu)],
            vec!["工具链".to_string(), cell(&env.machine.toolchain)],
            vec!["仓库".to_string(), cell(&env.git.repo)],
            vec!["提交".to_string(), cell(&env.git.commit)],
            vec!["分支".to_string(), cell(&env.git.branch)],
            vec![
                "工作区".to_string(),
                if env.git.dirty {
                    "有未提交改动".to_string()
                } else {
                    "干净".to_string()
                },
            ],
        ],
    ));

    out.push_str("\n## doctor 逐项结果\n\n");
    match report.doctor.data() {
        Some(doctor_report) => {
            let rows: Vec<Vec<String>> = doctor_report
                .checks
                .iter()
                .enumerate()
                .map(|(index, check)| {
                    vec![
                        (index + 1).to_string(),
                        cell(&check.name),
                        check.status.as_str().to_string(),
                        cell(&check.summary),
                    ]
                })
                .collect();
            out.push_str(&table(&["#", "检查", "状态", "结论"], &rows));
            out.push_str(&format!(
                "\n合计：{} ok / {} warn / {} error；控制面 {}，STUN {}，中继 {}。\n",
                doctor_report.summary.ok,
                doctor_report.summary.warn,
                doctor_report.summary.error,
                doctor_report.server,
                doctor_report.stun,
                doctor_report
                    .relay
                    .clone()
                    .unwrap_or_else(|| "未指定".to_string())
            ));
            let evidence: Vec<&Check> = doctor_report
                .checks
                .iter()
                .filter(|check| !check.evidence.is_empty())
                .collect();
            if !evidence.is_empty() {
                out.push_str("\n证据：\n\n");
                for check in evidence {
                    out.push_str(&format!("- {}\n", check.name));
                    for line in &check.evidence {
                        out.push_str(&format!("  - {}\n", cell(line)));
                    }
                }
            }
        }
        None => {
            out.push_str(&format!(
                "SKIPPED — {}\n",
                report.doctor.reason().unwrap_or("无 doctor 产物")
            ));
        }
    }

    out.push_str("\n## selftest\n\n");
    match report.selftest.data() {
        Some(selftest) => {
            out.push_str(&table(
                &["指标", "值"],
                &[
                    vec![
                        "Noise 握手".to_string(),
                        format!(
                            "{}（{} ms）",
                            if selftest.handshake_ok {
                                "通过"
                            } else {
                                "失败"
                            },
                            selftest.handshake_ms
                        ),
                    ],
                    vec!["输入事件".to_string(), format!("{} ms", selftest.input_ms)],
                    vec![
                        "剪贴板".to_string(),
                        format!("{} 字节（{} ms）", selftest.clipboard_bytes, selftest.clipboard_ms),
                    ],
                    vec![
                        "视频分片".to_string(),
                        format!("{} 帧 / {} 字节", selftest.video_frames, selftest.video_bytes),
                    ],
                    vec![
                        "文件传输".to_string(),
                        format!(
                            "{} 字节；{} ms；{:.1} KiB/s；{}",
                            selftest.file_bytes,
                            selftest.file_ms,
                            selftest.file_throughput_kib_s,
                            if selftest.file_verified {
                                "sha256 一致"
                            } else {
                                "sha256 不一致"
                            }
                        ),
                    ],
                    vec![
                        "回环 rtt".to_string(),
                        format!(
                            "{} / jitter {}",
                            ms(selftest.rtt_us as f64 / 1000.0),
                            ms(selftest.jitter_us as f64 / 1000.0)
                        ),
                    ],
                ],
            ));
        }
        None => {
            out.push_str(&format!(
                "SKIPPED — {}\n",
                report.selftest.reason().unwrap_or("无 selftest 产物")
            ));
        }
    }

    out.push_str("\n## 双机演练关键指标\n\n");
    match report.drill.data() {
        Some(drill) => {
            let mut rows = vec![
                vec!["拓扑".to_string(), cell(&drill.topology)],
                vec!["运行目录".to_string(), cell(&drill.run_dir)],
                vec![
                    "地址".to_string(),
                    cell(&format!(
                        "host={} controller={}",
                        drill.host_address, drill.controller_address
                    )),
                ],
                vec![
                    "路径类型".to_string(),
                    cell(if drill.path_kind.is_empty() {
                        "未记录"
                    } else {
                        drill.path_kind.as_str()
                    }),
                ],
                vec![
                    "解码帧数".to_string(),
                    format!(
                        "{}（期望 ≥ {}）",
                        drill.frames_decoded, drill.expected_frames
                    ),
                ],
                vec!["主机发出帧".to_string(), drill.host_frames_sent.to_string()],
                vec![
                    "RTT".to_string(),
                    drill.rtt_ms.map(ms).unwrap_or_else(|| "n/a".to_string()),
                ],
                vec![
                    "采集源".to_string(),
                    cell(if drill.capture_source.is_empty() {
                        "未记录"
                    } else {
                        drill.capture_source.as_str()
                    }),
                ],
                vec![
                    "文件".to_string(),
                    format!(
                        "{} 字节（{}）",
                        drill.file_bytes,
                        sha_verdict(&drill.file_sha256_received, drill.file_verified)
                    ),
                ],
                vec!["sha256 发送".to_string(), cell(&drill.file_sha256_sent)],
                vec!["sha256 接收".to_string(), cell(&drill.file_sha256_received)],
                vec![
                    "剪贴板".to_string(),
                    format!(
                        "updates={} applied={}（{} 字节）",
                        drill.clipboard_updates, drill.clipboard_applied, drill.clipboard_text_bytes
                    ),
                ],
                vec![
                    "会话结束原因".to_string(),
                    cell(if drill.session_closed_by.is_empty() {
                        "未记录"
                    } else {
                        drill.session_closed_by.as_str()
                    }),
                ],
                vec!["脚本判定".to_string(), cell(&drill.result)],
            ];
            if let Some(fallback) = &drill.capture_fallback {
                rows.push(vec!["采集降级".to_string(), cell(fallback)]);
            }
            if !drill.address_note.is_empty() {
                rows.push(vec!["地址说明".to_string(), cell(&drill.address_note)]);
            }
            out.push_str(&table(&["指标", "结果"], &rows));
        }
        None => {
            out.push_str(&format!(
                "SKIPPED — {}\n",
                report.drill.reason().unwrap_or("无演练产物")
            ));
        }
    }

    out.push_str("\n## 跨网验收（两物理设备）\n\n");
    out.push_str(&format!("SKIPPED — {CROSS_NETWORK_REASON}。\n\n"));
    out.push_str(&format!(
        "这一行不会因为本机通过而变成 PASS：跨网结论只认两套真实网络上的实测结果。\n\
         命令序列、逐项判定标准与 NAT/中继/防火墙排障见 {CROSS_NETWORK_MANUAL}。\n"
    ));

    out.push_str("\n## 结论\n\n");
    out.push_str(&format!("- {}\n", local_headline(report)));
    out.push_str(&format!("- {}\n", cross_network_headline()));
    out
}

/// The same report as JSON, for archival and diffing.
pub fn to_json(report: &Report) -> Value {
    json!({
        "schema": SCHEMA_NAME,
        "schema_version": SCHEMA_VERSION,
        "environment": report.environment,
        "items": items(report)
            .iter()
            .map(|item| {
                json!({
                    "name": item.name,
                    "status": item.status.as_str(),
                    "detail": item.detail,
                })
            })
            .collect::<Vec<_>>(),
        "doctor": report.doctor,
        "selftest": report.selftest,
        "drill": report.drill,
        "cross_network": {
            "state": "skipped",
            "reason": CROSS_NETWORK_REASON,
            "manual": CROSS_NETWORK_MANUAL,
        },
        "conclusion": {
            "local": local_verdict(report).as_str(),
            "local_headline": local_headline(report),
            "cross_network": "SKIPPED",
            "cross_network_headline": cross_network_headline(),
        },
        "exit_code": exit_code(report),
    })
}

// ---------------------------------------------------------------------------
// Collection (the only impure part)
// ---------------------------------------------------------------------------

/// Current unix time in seconds.
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|delta| delta.as_secs())
        .unwrap_or(0)
}

/// Format a unix timestamp as RFC 3339 UTC (2026-11-28T09:41:12Z).
///
/// Hand-rolled because the workspace deliberately has no date-time crate; the
/// civil-date conversion is Howard Hinnant's civil_from_days.
pub fn format_utc(unix: u64) -> String {
    let days = (unix / 86_400) as i64;
    let rem = (unix % 86_400) as u64;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// Like command_output, but an empty result is meaningful (a clean working tree
/// prints nothing), so only a failed run yields None.
fn command_output_allow_empty(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn command_output(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// Read the CPU model; best effort, "unknown" when the platform hides it.
pub fn cpu_model() -> String {
    #[cfg(target_os = "macos")]
    {
        if let Some(brand) = command_output("sysctl", &["-n", "machdep.cpu.brand_string"]) {
            return brand;
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(text) = std::fs::read_to_string("/proc/cpuinfo") {
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("model name") {
                    return rest.trim_start_matches([':', ' ']).to_string();
                }
            }
        }
    }
    "unknown".to_string()
}

/// Artifacts this command rewrites on every run. They must not make the tree
/// look dirty, otherwise the report would always claim an unclean checkout.
pub const OWN_ARTIFACTS: &[&str] = &[
    "docs/operations/acceptance-report.md",
    "target/acceptance/acceptance.json",
];

/// Decide whether "git status --porcelain" output means an unclean tree, ignoring
/// the files this report overwrites itself. Pure, so the rule is testable.
pub fn dirty_from_status(status: &str) -> bool {
    status
        .lines()
        .filter(|line| !line.trim().is_empty())
        .any(|line| {
            // Porcelain v1: two status columns, a space, then the path. A rename
            // prints "old -> new"; either side counts.
            let path = line.get(3..).unwrap_or("").trim();
            let (old, new) = match path.split_once(" -> ") {
                Some((old, new)) => (old.trim(), new.trim()),
                None => (path, path),
            };
            !OWN_ARTIFACTS
                .iter()
                .any(|artifact| old.ends_with(artifact) || new.ends_with(artifact))
        })
}

/// Commit, branch and dirtiness of the checkout that produced this report.
pub fn collect_git() -> GitState {
    let repo = command_output("git", &["rev-parse", "--show-toplevel"])
        .unwrap_or_else(|| "unknown".to_string());
    let commit = command_output("git", &["rev-parse", "HEAD"]).unwrap_or_default();
    let commit_short =
        command_output("git", &["rev-parse", "--short", "HEAD"]).unwrap_or_default();
    let subject = command_output("git", &["log", "-1", "--pretty=%s"]).unwrap_or_default();
    let branch = command_output("git", &["rev-parse", "--abbrev-ref", "HEAD"])
        .unwrap_or_else(|| "unknown".to_string());
    // A clean tree prints nothing, so an empty answer must not read as "git
    // failed" and flip the report to dirty.
    let dirty = command_output_allow_empty("git", &["status", "--porcelain"])
        .map(|text| dirty_from_status(&text))
        .unwrap_or(true);
    GitState {
        repo,
        commit,
        commit_short,
        subject,
        branch,
        dirty,
    }
}

/// Everything that identifies this run.
pub fn collect_environment(unix: u64) -> Environment {
    Environment {
        generated_at_utc: format_utc(unix),
        generated_at_local: command_output("date", &["+%Y-%m-%dT%H:%M:%S%z"])
            .unwrap_or_default(),
        version: er_core::version::APP_VERSION.to_string(),
        machine: Machine {
            hostname: command_output("uname", &["-n"]).unwrap_or_else(|| "unknown".to_string()),
            platform: er_core::version::platform_tag(),
            os: command_output("uname", &["-srm"]).unwrap_or_else(|| "unknown".to_string()),
            cpu: cpu_model(),
            toolchain: command_output("rustc", &["--version"])
                .unwrap_or_else(|| "unknown".to_string()),
        },
        git: collect_git(),
    }
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path, what: &str) -> Result<T> {
    let text = std::fs::read_to_string(path).map_err(|err| {
        EasyRemoteError::new(
            ErrorCode::ConfigInvalid,
            format!("{what}: cannot read {}: {err}", path.display()),
        )
    })?;
    serde_json::from_str(&text).map_err(|err| {
        EasyRemoteError::new(
            ErrorCode::ConfigInvalid,
            format!("{what}: {} is not valid JSON: {err}", path.display()),
        )
    })
}

/// Resolved command-line options for acceptance-report.
#[derive(Debug, Clone)]
pub struct Options {
    pub json: bool,
    pub md_out: Option<PathBuf>,
    pub json_out: Option<PathBuf>,
    pub drill_dir: Option<PathBuf>,
    pub doctor_json: Option<PathBuf>,
    pub selftest_json: Option<PathBuf>,
    pub no_doctor: bool,
    pub no_selftest: bool,
    /// Flags forwarded to doctor (server/stun/relay/timeout).
    pub doctor_flags: Vec<String>,
}

fn flag_value(flags: &[String], name: &str) -> Option<String> {
    flags
        .iter()
        .position(|flag| flag == name)
        .and_then(|index| flags.get(index + 1).cloned())
}

fn has_flag(flags: &[String], name: &str) -> bool {
    flags.iter().any(|flag| flag == name)
}

/// Parse the documented flags. Pure.
pub fn parse_options(flags: &[String]) -> Result<Options> {
    let options = Options {
        json: has_flag(flags, "--json"),
        md_out: flag_value(flags, "--md").map(PathBuf::from),
        json_out: flag_value(flags, "--json-out").map(PathBuf::from),
        drill_dir: flag_value(flags, "--drill-dir").map(PathBuf::from),
        doctor_json: flag_value(flags, "--doctor-json").map(PathBuf::from),
        selftest_json: flag_value(flags, "--selftest-json").map(PathBuf::from),
        no_doctor: has_flag(flags, "--no-doctor"),
        no_selftest: has_flag(flags, "--no-selftest"),
        doctor_flags: flags.to_vec(),
    };
    if options.no_doctor && options.doctor_json.is_some() {
        return Err(EasyRemoteError::new(
            ErrorCode::ConfigInvalid,
            "--no-doctor and --doctor-json are mutually exclusive",
        ));
    }
    if options.no_selftest && options.selftest_json.is_some() {
        return Err(EasyRemoteError::new(
            ErrorCode::ConfigInvalid,
            "--no-selftest and --selftest-json are mutually exclusive",
        ));
    }
    Ok(options)
}

async fn collect_doctor(options: &Options) -> Result<Section<DoctorReport>> {
    if options.no_doctor {
        return Ok(Section::skipped("--no-doctor：本次运行显式跳过 doctor"));
    }
    if let Some(path) = &options.doctor_json {
        return Ok(Section::collected(read_json(path, "--doctor-json")?));
    }
    let doctor_options = doctor::parse_options(&options.doctor_flags)?;
    Ok(Section::collected(doctor::run(doctor_options).await?))
}

async fn collect_selftest(options: &Options) -> Result<Section<SelftestReport>> {
    if options.no_selftest {
        return Ok(Section::skipped("--no-selftest：本次运行显式跳过 selftest"));
    }
    if let Some(path) = &options.selftest_json {
        return Ok(Section::collected(read_json(path, "--selftest-json")?));
    }
    Ok(Section::collected(er_agent::selftest::run(256).await?))
}

fn collect_drill(options: &Options) -> Section<DrillEvidence> {
    let Some(dir) = &options.drill_dir else {
        return Section::skipped(
            "未提供 --drill-dir：本次运行没有落盘的双机演练产物（跨网结论另有手册，不在本机采集）",
        );
    };
    let artifact = dir.join(DRILL_ARTIFACT);
    if !artifact.exists() {
        return Section::skipped(format!(
            "{} 不存在：该目录没有机器可读的演练摘要",
            artifact.display()
        ));
    }
    match read_json::<DrillEvidence>(&artifact, "--drill-dir") {
        Ok(data) => Section::collected(data),
        Err(err) => Section::skipped(format!("{} 无法解析：{}", artifact.display(), err.message)),
    }
}

/// Build the report from whatever evidence exists.
pub async fn collect(options: &Options) -> Result<Report> {
    let environment = collect_environment(now_unix());
    let doctor = collect_doctor(options).await?;
    let selftest = collect_selftest(options).await?;
    let drill = collect_drill(options);
    Ok(Report {
        environment,
        doctor,
        selftest,
        drill,
    })
}

fn write_file(path: &Path, contents: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|err| {
                EasyRemoteError::new(
                    ErrorCode::InternalStorage,
                    format!("cannot create {}: {err}", parent.display()),
                )
            })?;
        }
    }
    std::fs::write(path, contents).map_err(|err| {
        EasyRemoteError::new(
            ErrorCode::InternalStorage,
            format!("cannot write {}: {err}", path.display()),
        )
    })
}

/// The acceptance-report entry point; returns the process exit code.
pub async fn run_command(flags: &[String]) -> Result<i32> {
    let options = parse_options(flags)?;
    let report = collect(&options).await?;
    let markdown = render_markdown(&report);
    let document = to_json(&report);
    let json_text = serde_json::to_string_pretty(&document)?;

    if let Some(path) = &options.md_out {
        write_file(path, &markdown)?;
    }
    if let Some(path) = &options.json_out {
        write_file(path, &json_text)?;
    }

    if options.json {
        println!("{json_text}");
    } else {
        print!("{markdown}");
        if let Some(path) = &options.md_out {
            println!("\nmarkdown -> {}", path.display());
        }
        if let Some(path) = &options.json_out {
            println!("json -> {}", path.display());
        }
    }
    Ok(exit_code(&report))
}

// ---------------------------------------------------------------------------
// Tests: fixed evidence in, exact rows and verdicts out
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn doctor_report(checks: Vec<Check>) -> DoctorReport {
        let summary = doctor::Summary::from_checks(&checks);
        DoctorReport {
            version: "0.1.0".to_string(),
            platform: "macos-aarch64".to_string(),
            server: "http://127.0.0.1:41871".to_string(),
            stun: "stun.l.google.com:19302".to_string(),
            relay: Some("127.0.0.1:41872".to_string()),
            checks,
            summary,
        }
    }

    fn healthy_doctor() -> DoctorReport {
        doctor_report(vec![
            Check::new("screen_recording", Status::Ok, "已授权")
                .with_evidence(vec!["CGPreflightScreenCaptureAccess() = true"]),
            Check::new("stun", Status::Ok, "映射 203.0.113.7:22002 rtt 67.6 ms"),
        ])
    }

    fn selftest(passed: bool) -> SelftestReport {
        SelftestReport {
            handshake_ok: passed,
            handshake_ms: 34,
            input_ms: 2,
            clipboard_ms: 1,
            clipboard_bytes: 21,
            video_frames: 10,
            video_bytes: 184_320,
            file_bytes: 262_144,
            file_ms: 140,
            file_throughput_kib_s: 1829.0,
            file_verified: passed,
            rtt_us: 2_020,
            jitter_us: 30,
        }
    }

    fn drill(passed: bool) -> DrillEvidence {
        DrillEvidence {
            schema: 1,
            run_dir: "target/drill/latest".to_string(),
            generated_at: "2026-11-28T09:40:00Z".to_string(),
            topology: "single-machine-two-process".to_string(),
            host_address: "192.168.1.192".to_string(),
            controller_address: "127.0.0.1".to_string(),
            address_note: "127.0.0.2 is not bindable here".to_string(),
            control_plane: "http://127.0.0.1:41871".to_string(),
            relay: "127.0.0.1:41872/udp".to_string(),
            path_kind: if passed {
                "direct".to_string()
            } else {
                "relay".to_string()
            },
            frames_decoded: 10,
            expected_frames: 10,
            host_frames_sent: 160,
            rtt_ms: Some(16.12),
            capture_source: "platform".to_string(),
            capture_fallback: None,
            file_bytes: 262_144,
            file_sha256_sent: "aa11".to_string(),
            file_sha256_received: "aa11".to_string(),
            file_verified: passed,
            file_host_path: "target/drill/latest/host/received/payload.bin".to_string(),
            clipboard_updates: 1,
            clipboard_applied: 0,
            clipboard_text_bytes: 21,
            session_closed_by: "peer End".to_string(),
            result: if passed { "PASS" } else { "FAIL" }.to_string(),
        }
    }

    fn environment() -> Environment {
        Environment {
            generated_at_utc: "2026-11-28T09:41:12Z".to_string(),
            generated_at_local: "2026-11-28T17:41:12+0800".to_string(),
            version: "0.1.0".to_string(),
            machine: Machine {
                hostname: "drillbox".to_string(),
                platform: "macos-aarch64".to_string(),
                os: "Darwin 24.1.0 arm64".to_string(),
                cpu: "Apple M3 Pro".to_string(),
                toolchain: "rustc 1.95.0".to_string(),
            },
            git: GitState {
                repo: "/tmp/easyremote".to_string(),
                commit: "0123456789abcdef0123456789abcdef01234567".to_string(),
                commit_short: "0123456".to_string(),
                subject: "feat(cli): acceptance report".to_string(),
                branch: "main".to_string(),
                dirty: false,
            },
        }
    }

    fn full_report() -> Report {
        Report {
            environment: environment(),
            doctor: Section::collected(healthy_doctor()),
            selftest: Section::collected(selftest(true)),
            drill: Section::collected(drill(true)),
        }
    }

    #[test]
    fn utc_formatting_matches_rfc3339_for_known_instants() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(format_utc(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(format_utc(1_700_000_013), "2023-11-14T22:13:33Z");
    }

    #[test]
    fn a_complete_run_is_pass_and_names_the_path_kind() {
        let report = full_report();
        assert_eq!(local_verdict(&report), LocalVerdict::Pass);
        assert_eq!(exit_code(&report), 0);
        assert_eq!(
            local_headline(&report),
            "本机验收：PASS（doctor 无 error、selftest 通过、双机演练 PASS：direct）"
        );
    }

    #[test]
    fn overview_rows_carry_every_metric_in_a_fixed_shape() {
        let rows = items(&full_report());
        assert_eq!(rows.len(), 4, "doctor, selftest, drill, cross-network");
        assert_eq!(rows[0].name, "doctor");
        assert_eq!(rows[0].status, ItemStatus::Pass);
        assert_eq!(rows[0].detail, "2 项：2 ok / 0 warn / 0 error");
        assert_eq!(rows[1].name, "selftest");
        assert_eq!(
            rows[1].detail,
            "握手 34 ms；视频 10 帧；文件 262144 字节（sha256 一致）；回环 rtt 2.02 ms"
        );
        assert_eq!(rows[2].name, "双机演练");
        assert_eq!(
            rows[2].detail,
            "direct；解码 10 帧（期望 ≥ 10）；rtt 16.12 ms；文件 262144 字节（sha256 一致）；剪贴板 1 条"
        );
        assert_eq!(rows[3].status, ItemStatus::Skip);
        assert_eq!(rows[3].detail, CROSS_NETWORK_REASON);
    }

    #[test]
    fn markdown_contains_the_overview_table_and_both_conclusions() {
        let markdown = render_markdown(&full_report());
        assert!(markdown.contains("| 项 | 结果 | 依据 |"));
        assert!(markdown.contains("| doctor | PASS | 2 项：2 ok / 0 warn / 0 error |"));
        assert!(markdown.contains(
            "| 双机演练 | PASS | direct；解码 10 帧（期望 ≥ 10）；rtt 16.12 ms；文件 262144 字节（sha256 一致）；剪贴板 1 条 |"
        ));
        assert!(markdown.contains("| 跨网（两物理设备） | SKIPPED |"));
        assert!(markdown.contains("- 本机验收：PASS"));
        assert!(markdown.contains("- 跨网验收：SKIPPED —"));
        assert!(markdown.contains(CROSS_NETWORK_MANUAL));
        assert!(markdown.contains("| 路径类型 | direct |"));
        assert!(markdown.contains("| RTT | 16.12 ms |"));
        assert!(markdown.contains("| sha256 发送 | aa11 |"));
        assert!(markdown.contains("| 剪贴板 | updates=1 applied=0（21 字节） |"));
        assert!(markdown.contains("| 采集源 | platform |"));
        assert!(markdown.contains("- 生成时间：2026-11-28T09:41:12Z"));
        assert!(markdown.contains("- 提交：0123456 feat(cli): acceptance report"));
        assert!(
            !markdown.contains("采集降级"),
            "capture degraded, but no fallback reason was recorded"
        );
    }

    #[test]
    fn doctor_errors_fail_the_run_and_are_named() {
        let mut report = full_report();
        report.doctor = Section::collected(doctor_report(vec![
            Check::new("screen_recording", Status::Error, "未授权"),
            Check::new("stun", Status::Warn, "超时"),
        ]));
        assert_eq!(local_verdict(&report), LocalVerdict::Fail);
        assert_eq!(exit_code(&report), 1);
        assert_eq!(
            doctor_item(&report.doctor).detail,
            "2 项：0 ok / 1 warn / 1 error（error: screen_recording）"
        );
        let headline = local_headline(&report);
        assert!(
            headline.starts_with("本机验收：FAIL — doctor: 2 项：0 ok / 1 warn / 1 error"),
            "unexpected headline: {headline}"
        );
        assert!(headline.contains("screen_recording"));
    }

    #[test]
    fn a_failed_file_transfer_or_clipboard_breaks_the_drill_row() {
        let mut evidence = drill(true);
        evidence.file_verified = false;
        evidence.file_sha256_received = "bb22".to_string();
        evidence.clipboard_updates = 0;
        let item = drill_item(&Section::collected(evidence));
        assert_eq!(item.status, ItemStatus::Fail);
        assert!(item.detail.contains("sha256 不一致"), "{}", item.detail);
        assert!(item.detail.contains("文件未通过校验"), "{}", item.detail);
        assert!(item.detail.contains("剪贴板 0 条到达"), "{}", item.detail);
    }

    #[test]
    fn too_few_frames_fail_the_drill_even_when_the_script_said_pass() {
        let mut evidence = drill(true);
        evidence.frames_decoded = 4;
        let item = drill_item(&Section::collected(evidence));
        assert_eq!(item.status, ItemStatus::Fail);
        assert!(item.detail.contains("解码 4 帧 < 期望 10"), "{}", item.detail);
    }

    #[test]
    fn a_missing_artifact_is_skipped_with_its_reason_never_passed() {
        let report = Report {
            environment: environment(),
            doctor: Section::collected(healthy_doctor()),
            selftest: Section::collected(selftest(true)),
            drill: Section::skipped("未提供 --drill-dir"),
        };
        assert_eq!(local_verdict(&report), LocalVerdict::Incomplete);
        assert_eq!(exit_code(&report), 2);
        assert_eq!(
            local_headline(&report),
            "本机验收：INCOMPLETE — 跳过 双机演练（未提供 --drill-dir）"
        );
        let markdown = render_markdown(&report);
        assert!(markdown.contains("## 双机演练关键指标\n\nSKIPPED — 未提供 --drill-dir"));
        assert!(markdown.contains("| 双机演练 | SKIPPED | 未提供 --drill-dir |"));
    }

    #[test]
    fn json_document_carries_the_sections_and_the_conclusion() {
        let value = to_json(&full_report());
        assert_eq!(value["schema"], SCHEMA_NAME);
        assert_eq!(value["schema_version"], SCHEMA_VERSION);
        assert_eq!(value["items"][0]["name"], "doctor");
        assert_eq!(value["items"][2]["status"], "PASS");
        assert_eq!(value["items"][3]["status"], "SKIPPED");
        assert_eq!(value["doctor"]["state"], "collected");
        assert_eq!(value["doctor"]["data"]["summary"]["ok"], 2);
        assert_eq!(value["selftest"]["data"]["file_verified"], true);
        assert_eq!(value["drill"]["data"]["path_kind"], "direct");
        assert_eq!(value["drill"]["data"]["rtt_ms"], 16.12);
        assert_eq!(value["cross_network"]["state"], "skipped");
        assert_eq!(value["cross_network"]["manual"], CROSS_NETWORK_MANUAL);
        assert_eq!(value["conclusion"]["local"], "PASS");
        assert_eq!(value["conclusion"]["cross_network"], "SKIPPED");
        assert_eq!(value["exit_code"], 0);
    }

    #[test]
    fn skipped_sections_serialise_with_the_reason_not_as_empty_data() {
        let report = Report {
            environment: environment(),
            doctor: Section::skipped("--no-doctor"),
            selftest: Section::skipped("--no-selftest"),
            drill: Section::skipped("没有演练产物"),
        };
        let value = to_json(&report);
        assert_eq!(value["doctor"]["state"], "skipped");
        assert_eq!(value["doctor"]["reason"], "--no-doctor");
        assert!(value["doctor"].get("data").is_none());
        assert_eq!(value["conclusion"]["local"], "INCOMPLETE");
        assert_eq!(value["exit_code"], 2);
        let headline = local_headline(&report);
        assert!(
            headline.starts_with("本机验收：INCOMPLETE — 跳过 doctor（--no-doctor）"),
            "{headline}"
        );
        assert!(headline.contains("selftest（--no-selftest）"));
    }

    #[test]
    fn options_reject_conflicting_and_parse_the_documented_flags() {
        let args: Vec<String> = [
            "--json",
            "--md",
            "docs/operations/acceptance-report.md",
            "--json-out",
            "target/acceptance/report.json",
            "--drill-dir",
            "target/drill/latest",
        ]
        .iter()
        .map(|value| value.to_string())
        .collect();
        let options = parse_options(&args).expect("flags");
        assert!(options.json);
        assert_eq!(
            options.md_out,
            Some(PathBuf::from("docs/operations/acceptance-report.md"))
        );
        assert_eq!(
            options.json_out,
            Some(PathBuf::from("target/acceptance/report.json"))
        );
        assert_eq!(options.drill_dir, Some(PathBuf::from("target/drill/latest")));
        assert!(!options.no_doctor);

        let conflicting: Vec<String> = ["--no-doctor", "--doctor-json", "x.json"]
            .iter()
            .map(|value| value.to_string())
            .collect();
        assert_eq!(
            parse_options(&conflicting).expect_err("conflict").code,
            ErrorCode::ConfigInvalid
        );
        let conflicting_selftest: Vec<String> = ["--no-selftest", "--selftest-json", "x.json"]
            .iter()
            .map(|value| value.to_string())
            .collect();
        assert_eq!(
            parse_options(&conflicting_selftest)
                .expect_err("conflict")
                .code,
            ErrorCode::ConfigInvalid
        );
    }

    #[test]
    fn a_drill_artifact_from_disk_round_trips_through_the_schema() {
        let dir = std::env::temp_dir().join(format!("er-drill-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join(DRILL_ARTIFACT);
        std::fs::write(
            &path,
            r#"{
              "schema": 1,
              "topology": "single-machine-two-process",
              "path_kind": "direct P2P",
              "frames_decoded": 10,
              "expected_frames": 10,
              "rtt_ms": 16.12,
              "file_bytes": 262144,
              "file_sha256_sent": "aa11",
              "file_sha256_received": "aa11",
              "file_verified": true,
              "clipboard_updates": 1,
              "result": "PASS"
            }"#,
        )
        .expect("write artifact");
        let options = Options {
            json: false,
            md_out: None,
            json_out: None,
            drill_dir: Some(dir.clone()),
            doctor_json: None,
            selftest_json: None,
            no_doctor: true,
            no_selftest: true,
            doctor_flags: Vec::new(),
        };
        let section = collect_drill(&options);
        let data = section.data().expect("parsed");
        assert_eq!(data.path_kind, "direct P2P");
        assert_eq!(data.rtt_ms, Some(16.12));
        assert_eq!(drill_item(&section).status, ItemStatus::Pass);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn own_outputs_do_not_count_as_a_dirty_tree() {
        assert!(!dirty_from_status(""));
        assert!(!dirty_from_status("\n"));
        assert!(
            !dirty_from_status(" M docs/operations/acceptance-report.md\n"),
            "the report rewrites itself every run; that is not an unclean tree"
        );
        assert!(!dirty_from_status(
            " M docs/operations/acceptance-report.md\n?? target/acceptance/acceptance.json\n"
        ));
        assert!(
            dirty_from_status(" M docs/operations/acceptance-report.md\nA  crates/er-cli/src/acceptance.rs\n"),
            "a real change still makes the tree dirty"
        );
        assert!(dirty_from_status("?? untracked.txt\n"));
        assert!(
            dirty_from_status("R  docs/old.md -> docs/operations/acceptance-report.md\n?? src/new.rs\n"),
            "a rename does not hide the other pending change"
        );
        assert!(
            !dirty_from_status("R  docs/old.md -> docs/operations/acceptance-report.md\n"),
            "the rename target alone is still this report"
        );
    }
}
