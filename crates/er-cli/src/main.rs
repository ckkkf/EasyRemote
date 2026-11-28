//! EasyRemote command line client.
//!
//! Commands implemented here are the ones that can be verified locally without a
//! control plane: capability probing, network diagnostics, a machine readiness
//! doctor and a full loopback session self-test. Account/device commands are
//! handled by er-hostd / er-control and the web console; this binary
//! deliberately does not pretend to have them.

mod acceptance;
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
  easyremote acceptance-report [--md PATH] [--json-out PATH] [--drill-dir DIR]
                    [--doctor-json PATH] [--selftest-json PATH]
                    [--no-doctor] [--no-selftest] [--json]
                    [--server URL] [--stun HOST:PORT] [--relay HOST:PORT]

说明:
  diagnose   真实查询 STUN、枚举本机候选地址，并打印可直连性判断
  doctor     逐项验证本机能否真正当主机：屏幕录制/辅助功能权限（macOS 真实
             TCC 预检）、ffmpeg 与硬件编码器、ffmpeg 采集设备、STUN 与公网
             映射、控制面 /healthz 与 /version、中继 UDP 可达性。每项给出
             ok/warn/error 与依据；有 error 时退出码为 1
  selftest   在本机回环上跑一次完整会话：Noise 握手、输入、剪贴板、
             视频分片、可靠控制流上的文件传输，并报告每步耗时
  acceptance-report
             把 doctor、selftest 与双机演练产物聚合成一份 Markdown + JSON 验收
             报告：doctor 逐项、selftest 指标、演练的路径类型/帧数/RTT/sha256/
             剪贴板、当前 commit 与机器信息。没有产物的项标 SKIPPED 并写明原因
             （跨网项永远 SKIPPED：需要两台物理设备）。退出码 0 通过、1 有失败、
             2 有跳过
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
        "acceptance-report" => acceptance::run_command(&flags).await,
        "help" | "--help" | "-h" => {
            println!("{}", USAGE.replace("{version}", er_core::version::APP_VERSION));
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
    println!("  接口地址        {}", interfaces.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(", "));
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
    println!("  握手            {} ms（{}）", report.handshake_ms, if report.handshake_ok { "通过" } else { "失败" });
    println!("  输入事件        {} ms", report.input_ms);
    println!("  剪贴板          {} ms（{} 字节）", report.clipboard_ms, report.clipboard_bytes);
    println!("  视频分片        {} 帧 / {} 字节", report.video_frames, report.video_bytes);
    println!(
        "  文件传输        {} 字节，{} ms，{} KiB/s（校验 {}）",
        report.file_bytes,
        report.file_ms,
        report.file_throughput_kib_s,
        if report.file_verified { "一致" } else { "不一致" }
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
