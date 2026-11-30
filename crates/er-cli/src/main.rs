//! EasyRemote command line client.
//!
//! Commands implemented here are the ones that can be verified locally without a
//! control plane: capability probing, network diagnostics, a machine readiness
//! doctor and a full loopback session self-test. Account/device commands are
//! handled by er-hostd / er-control and the web console; this binary
//! deliberately does not pretend to have them.

mod doctor;

use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_net::candidate::{gather, local_addresses};
use er_net::path::{quality_score, PathSnapshot};
use std::time::Duration;

const USAGE: &str = "EasyRemote {version}

用法:
  easyremote version
  easyremote diagnose [--stun HOST:PORT] [--json]
  easyremote doctor [--json] [--server URL] [--stun HOST:PORT]
                    [--relay HOST:PORT] [--bind IP] [--ffmpeg PATH]
                    [--timeout-ms N]
  easyremote selftest [--size-kb N] [--json]

说明:
  diagnose   真实查询 STUN、枚举本机候选地址，并打印可直连性判断
  doctor     逐项验证本机能否真正当主机：屏幕录制/辅助功能权限（macOS 真实
             TCC 预检）、ffmpeg 与硬件编码器、ffmpeg 采集设备、STUN 与公网
             映射、控制面 /healthz 与 /version、中继 UDP 可达性。每项给出
             ok/warn/error 与依据；有 error 时退出码为 1
  selftest   在本机回环上跑一次**完整会话**并报告每步耗时。
             覆盖：Noise 握手、输入、剪贴板、视频分片、可靠控制流上的文件传输。
             **注意范围**：这是进程内回环，走的是 er-agent 的自研会话路径（legacy），
             **不测**控制面、EasyTier 入网、Sunshine 串流、真实渲染。
             它证明「协议与编解码本身是通的」，不证明「两台机器能连上」——
             后者要 doctor 加上真实的两台设备。
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let result = runtime.block_on(run(args));
    match result {
        // A doctor run that found failures still prints its full report; only
        // the exit code carries the verdict, so no extra error line is printed.
        Ok(code) if code != 0 => std::process::exit(code),
        Ok(_) => {}
        Err(err) => {
            eprintln!("error: {err}");
            std::process::exit(1);
        }
    }
}

async fn run(args: Vec<String>) -> Result<i32> {
    let command = args.first().map(String::as_str).unwrap_or("help");
    let flags: Vec<String> = args.iter().skip(1).cloned().collect();
    match command {
        "version" | "--version" | "-V" => {
            println!("easyremote {}", er_core::version::APP_VERSION);
            println!("protocol {}", er_core::version::PROTOCOL_VERSION);
            println!("platform {}", er_core::version::platform_tag());
            Ok(0)
        }
        "diagnose" => diagnose(&flags).await.map(|()| 0),
        "doctor" => doctor::run_command(&flags).await,
        "selftest" => selftest(&flags).await.map(|()| 0),
        "help" | "--help" | "-h" => {
            println!(
                "{}",
                USAGE.replace("{version}", er_core::version::APP_VERSION)
            );
            Ok(0)
        }
        other => Err(EasyRemoteError::new(
            ErrorCode::ConfigInvalid,
            format!("unknown command {other}"),
        )),
    }
}

fn flag_value(flags: &[String], name: &str) -> Option<String> {
    flags
        .iter()
        .position(|f| f == name)
        .and_then(|i| flags.get(i + 1).cloned())
}

fn has_flag(flags: &[String], name: &str) -> bool {
    flags.iter().any(|f| f == name)
}

async fn diagnose(flags: &[String]) -> Result<()> {
    let json = has_flag(flags, "--json");
    let stun_server = flag_value(flags, "--stun");
    let socket = tokio::net::UdpSocket::bind("0.0.0.0:0")
        .await
        .map_err(|e| EasyRemoteError::new(ErrorCode::NetNoCandidatePair, e.to_string()))?;
    let local = socket
        .local_addr()
        .map_err(|e| EasyRemoteError::new(ErrorCode::NetNoCandidatePair, e.to_string()))?;

    let servers: Vec<String> = match stun_server {
        Some(server) => vec![server],
        None => vec!["stun:stun.l.google.com:19302".to_string()],
    };
    let started = std::time::Instant::now();
    let gathering = gather(&socket, &servers, Duration::from_millis(1500)).await;
    let gather_ms = started.elapsed().as_millis();

    let interfaces = local_addresses();
    let candidates = match &gathering {
        Ok(candidates) => candidates.clone(),
        Err(err) => {
            if !json {
                eprintln!("warning: candidate gathering failed: {err}");
            }
            Vec::new()
        }
    };

    let mapped = candidates
        .iter()
        .find(|c| c.kind == er_net::CandidateKind::ServerReflexive)
        .map(|c| c.address);
    // A NAT is endpoint-independent enough for hole punching when the reflexive
    // mapping exists and differs from the local address.
    let punchable = mapped.map(|m| m.ip() != local.ip()).unwrap_or(false);

    if json {
        let report = serde_json::json!({
            "local_address": local,
            "interfaces": interfaces.iter().map(|ip| ip.to_string()).collect::<Vec<_>>(),
            "stun_servers": servers,
            "mapped_address": mapped.map(|m| m.to_string()),
            "punchable": punchable,
            "gather_ms": gather_ms,
            "candidates": candidates.iter().map(|c| c.to_dto()).collect::<Vec<_>>(),
        });
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }

    println!("EasyRemote diagnose");
    println!("  本地套接字      {local}");
    println!(
        "  接口地址        {}",
        interfaces
            .iter()
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );
    println!("  STUN 服务器     {}", servers.join(", "));
    println!("  候选收集耗时    {gather_ms} ms");
    match mapped {
        Some(addr) => println!("  公网映射        {addr}（NAT 穿透可行）"),
        None => println!("  公网映射        未获得（仅局域网/中继可用）"),
    }
    println!("  候选列表        {}", candidates.len());
    for candidate in &candidates {
        println!(
            "    - {:<6} {:<24} priority={}",
            candidate.kind.as_str(),
            candidate.address.to_string(),
            candidate.priority
        );
    }
    Ok(())
}

async fn selftest(flags: &[String]) -> Result<()> {
    let json = has_flag(flags, "--json");
    let size_kb: usize = flag_value(flags, "--size-kb")
        .and_then(|v| v.parse().ok())
        .unwrap_or(256);
    let report = er_agent::selftest::run(size_kb).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    println!("EasyRemote selftest");
    println!(
        "  握手            {} ms（{}）",
        report.handshake_ms,
        if report.handshake_ok {
            "通过"
        } else {
            "失败"
        }
    );
    println!("  输入事件        {} ms", report.input_ms);
    println!(
        "  剪贴板          {} ms（{} 字节）",
        report.clipboard_ms, report.clipboard_bytes
    );
    println!(
        "  视频分片        {} 帧 / {} 字节",
        report.video_frames, report.video_bytes
    );
    println!(
        "  文件传输        {} 字节，{} ms，{} KiB/s（校验 {}）",
        report.file_bytes,
        report.file_ms,
        report.file_throughput_kib_s,
        if report.file_verified {
            "一致"
        } else {
            "不一致"
        }
    );
    let score = quality_score(report.rtt_us as f64, report.jitter_us as f64, 0);
    let snapshot = PathSnapshot {
        kind: er_net::PathKind::Direct,
        state: er_net::PathState::Connected,
        rtt_ms: report.rtt_us as f32 / 1000.0,
        jitter_ms: report.jitter_us as f32 / 1000.0,
        loss_permille: 0,
        score,
        label: PathSnapshot::label_for(score),
    };
    println!(
        "  回环质量        rtt={:.2} ms jitter={:.2} ms score={} ({})",
        snapshot.rtt_ms, snapshot.jitter_ms, snapshot.score, snapshot.label
    );
    if !report.file_verified || !report.handshake_ok {
        return Err(EasyRemoteError::new(
            ErrorCode::InternalError,
            "self-test failed; see the report above",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod usage_tests {
    use super::*;

    /// `run()` 认的每个子命令，都必须在 `USAGE` 里出现。
    ///
    /// 为什么值得钉：加子命令时很容易只改 `match` 分支、忘了改 USAGE——
    /// 结果用户只能靠读源码发现这个命令存在（`er-control` 的 `stream` 就是这么漏的）。
    #[test]
    fn every_sub_command_is_documented_in_the_usage_block() {
        const COMMANDS: &[&str] = &["version", "diagnose", "doctor", "selftest"];
        let mut missing = Vec::new();
        for command in COMMANDS {
            if !USAGE.contains(command) {
                missing.push(*command);
            }
        }
        assert!(
            missing.is_empty(),
            "这些子命令在代码里有、--help 里没有：{missing:?}"
        );
    }

    /// `selftest` 的说明必须写清「不测什么」。
    ///
    /// 它跑的是进程内回环（legacy 自研会话路径），**不覆盖**控制面 / EasyTier /
    /// Sunshine / 真实渲染。不写清楚的话，用户会把它当成「整条产品链的自检」——
    /// 而它连两台机器能不能连上都回答不了。
    #[test]
    fn the_selftest_help_says_what_it_does_not_cover() {
        // 取**最后一段**：「selftest」在命令清单里也会出现一次，
        // 取第一段会拿到清单与说明之间的文字，测不到说明本身。
        let selftest_help = USAGE
            .rsplit("selftest")
            .next()
            .expect("USAGE 里必须有 selftest 段");
        for disclaimer in ["不测", "EasyTier", "Sunshine"] {
            assert!(
                selftest_help.contains(disclaimer),
                "selftest 的说明缺少「{disclaimer}」——用户会误以为它覆盖整条产品链"
            );
        }
    }
}
