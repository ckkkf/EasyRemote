//! `doctor` 的单元测试（从 `doctor.rs` 拆出）。

use crate::doctor::*;

fn check(name: &str, status: Status) -> Check {
    Check::new(name, status, "test")
}

#[test]
fn summary_counts_every_status_and_folds_to_the_worst() {
    let summary = Summary::from_checks(&[
        check("a", Status::Ok),
        check("b", Status::Ok),
        check("c", Status::Warn),
        check("d", Status::Error),
    ]);
    assert_eq!((summary.ok, summary.warn, summary.error), (2, 1, 1));
    assert_eq!(summary.status, Status::Error);

    let warned = Summary::from_checks(&[check("a", Status::Ok), check("b", Status::Warn)]);
    assert_eq!(warned.status, Status::Warn, "a warning must outrank ok");

    let empty = Summary::from_checks(&[]);
    assert_eq!(empty.status, Status::Ok);
    assert_eq!((empty.ok, empty.warn, empty.error), (0, 0, 0));
}

#[test]
fn report_exit_code_only_fails_on_errors() {
    let checks = vec![check("a", Status::Ok), check("b", Status::Warn)];
    let report = DoctorReport {
        version: "0.1.0".to_string(),
        platform: "macos-aarch64".to_string(),
        server: DEFAULT_SERVER.to_string(),
        stun: DEFAULT_STUN.to_string(),
        relay: None,
        summary: Summary::from_checks(&checks),
        checks,
    };
    assert_eq!(report.exit_code(), 0, "warnings are not failures");
    assert!(report.render_text().contains("warn"));

    let mut failing = report.clone();
    failing.checks.push(check("c", Status::Error));
    failing.summary = Summary::from_checks(&failing.checks);
    assert_eq!(failing.exit_code(), 1);
    assert_eq!(failing.summary.error, 1);
}

#[test]
fn status_serialises_lowercase_and_orders_by_severity() {
    assert_eq!(serde_json::to_string(&Status::Ok).unwrap(), "\"ok\"");
    assert_eq!(serde_json::to_string(&Status::Warn).unwrap(), "\"warn\"");
    assert_eq!(serde_json::to_string(&Status::Error).unwrap(), "\"error\"");
    assert!(Status::Ok.rank() < Status::Warn.rank());
    assert!(Status::Warn.rank() < Status::Error.rank());
}

#[test]
fn options_parse_defaults_and_reject_bad_values() {
    let defaults = parse_options(&[]).expect("defaults");
    assert_eq!(defaults.server, DEFAULT_SERVER);
    assert_eq!(defaults.stun, DEFAULT_STUN);
    assert!(defaults.relay.is_none());
    assert!(!defaults.json);
    assert_eq!(defaults.timeout, Duration::from_millis(DEFAULT_TIMEOUT_MS));

    let args: Vec<String> = [
        "--json",
        "--server",
        "https://remote.example:8443",
        "--relay",
        "127.0.0.1:3479",
        "--bind",
        "127.0.0.1",
        "--ffmpeg",
        "/opt/homebrew/bin/ffmpeg",
        "--timeout-ms",
        "2500",
    ]
    .iter()
    .map(|value| value.to_string())
    .collect();
    let options = parse_options(&args).expect("full flags");
    assert!(options.json);
    assert_eq!(options.server, "https://remote.example:8443");
    assert_eq!(options.relay.as_deref(), Some("127.0.0.1:3479"));
    assert_eq!(options.bind, Some(IpAddr::from([127, 0, 0, 1])));
    assert_eq!(
        options.ffmpeg,
        Some(PathBuf::from("/opt/homebrew/bin/ffmpeg"))
    );
    assert_eq!(options.timeout, Duration::from_millis(2500));

    let bad = |list: &[&str]| -> ErrorCode {
        parse_options(&list.iter().map(|v| v.to_string()).collect::<Vec<_>>())
            .expect_err("must be rejected")
            .code
    };
    assert_eq!(
        bad(&["--server", "127.0.0.1:8787"]),
        ErrorCode::ConfigInvalid
    );
    assert_eq!(bad(&["--bind", "not-an-ip"]), ErrorCode::ConfigInvalid);
    assert_eq!(bad(&["--timeout-ms", "0"]), ErrorCode::ConfigInvalid);
    assert_eq!(bad(&["--timeout-ms", "60001"]), ErrorCode::ConfigInvalid);
    assert_eq!(bad(&["--timeout-ms", "abc"]), ErrorCode::ConfigInvalid);
}

#[test]
fn only_hardware_encoder_names_are_reported() {
    let names: Vec<String> = [
        "libx264",
        "h264_videotoolbox",
        "aac",
        "hevc_videotoolbox",
        "h264_nvenc",
        "png",
    ]
    .iter()
    .map(|name| name.to_string())
    .collect();
    let hw = hardware_encoders(&names);
    assert_eq!(
        hw,
        vec![
            "h264_nvenc".to_string(),
            "h264_videotoolbox".to_string(),
            "hevc_videotoolbox".to_string()
        ],
        "only names carrying a hardware marker, sorted and deduplicated"
    );
    assert!(hardware_encoders(&["libx264".to_string()]).is_empty());
}

#[test]
fn health_verdict_separates_degraded_from_healthy() {
    assert_eq!(evaluate_health("ok", "ok").0, Status::Ok);
    let (status, summary) = evaluate_health("ok", "unavailable");
    assert_eq!(status, Status::Warn);
    assert!(summary.contains("unavailable"));
    assert_eq!(evaluate_health("degraded", "ok").0, Status::Warn);
}

#[test]
fn relay_probe_verdicts_match_the_protocol_expectations() {
    let (status, summary) = evaluate_relay_probe(&RelayProbeOutcome::Replied {
        bytes: 12,
        elapsed_ms: 3,
    });
    assert_eq!(status, Status::Ok);
    assert!(summary.contains("12"));

    assert_eq!(
        evaluate_relay_probe(&RelayProbeOutcome::Refused).0,
        Status::Error
    );

    let (status, _) = evaluate_relay_probe(&RelayProbeOutcome::TimedOut { elapsed_ms: 1500 });
    assert_eq!(
        status,
        Status::Warn,
        "a silent relay is expected: it drops unknown tags instead of answering"
    );

    assert_eq!(
        evaluate_relay_probe(&RelayProbeOutcome::Failed("boom".to_string())).0,
        Status::Error
    );
}

#[test]
fn stun_server_strings_split_into_host_and_default_port() {
    assert_eq!(
        stun_host_port("stun.l.google.com:19302").expect("host:port"),
        ("stun.l.google.com".to_string(), 19302)
    );
    assert_eq!(
        stun_host_port("stun:stun.l.google.com").expect("stun: scheme, default port"),
        ("stun.l.google.com".to_string(), 3478)
    );
    assert_eq!(
        stun_host_port("[2001:db8::1]:3478").expect("bracketed v6"),
        ("2001:db8::1".to_string(), 3478)
    );
    assert_eq!(
        stun_host_port("2001:db8::1").expect("bare v6 keeps its colons"),
        ("2001:db8::1".to_string(), 3478)
    );
    assert_eq!(
        stun_host_port("  ").expect_err("empty").code,
        ErrorCode::ConfigInvalid
    );
    assert_eq!(
        stun_host_port("[2001:db8::1").expect_err("unbalanced").code,
        ErrorCode::ConfigInvalid
    );
}

#[test]
fn punchability_compares_mapped_with_local() {
    let local: SocketAddr = "192.168.1.10:5000".parse().unwrap();
    assert!(mapped_address_is_punchable(
        "203.0.113.7:6000".parse().unwrap(),
        local
    ));
    assert!(!mapped_address_is_punchable(
        "192.168.1.10:5000".parse().unwrap(),
        local
    ));
}

#[test]
fn report_json_carries_status_and_evidence() {
    let checks = vec![check("screen_recording", Status::Error)
        .with_evidence(vec!["CGPreflightScreenCaptureAccess() = false"])];
    let report = DoctorReport {
        version: "0.1.0".to_string(),
        platform: "macos-aarch64".to_string(),
        server: DEFAULT_SERVER.to_string(),
        stun: DEFAULT_STUN.to_string(),
        relay: Some("127.0.0.1:3479".to_string()),
        summary: Summary::from_checks(&checks),
        checks,
    };
    let json = serde_json::to_value(&report).expect("serialise");
    assert_eq!(json["checks"][0]["status"], "error");
    assert_eq!(json["summary"]["error"], 1);
    assert_eq!(json["summary"]["status"], "error");
    assert_eq!(
        json["checks"][0]["evidence"][0],
        "CGPreflightScreenCaptureAccess() = false"
    );
}

/// 文档里列的检查项必须与代码注册的完全一致（双向）。
///
/// 为什么值得钉：`docs/operations/doctor.md` 有一张「检查项」表。
/// 加了新检查忘了写文档 → 用户不知道有这项；删了旧检查忘了删文档 →
/// 用户按文档排查一个不存在的项。两种都只能靠对表发现。
#[test]
fn the_documented_checks_match_the_registered_ones() {
    // 与 `run()` 里注册的顺序一致；改这里必须同步改文档。
    const REGISTERED: &[&str] = &[
        "screen_recording",
        "accessibility",
        "ffmpeg",
        "h264_encoder",
        "capture_devices",
        "stun",
        "control_plane",
        "relay_udp",
    ];

    let doc = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/operations/doctor.md"
    ))
    .expect("docs/operations/doctor.md 必须存在");

    let missing_from_doc: Vec<&&str> = REGISTERED
        .iter()
        .filter(|name| !doc.contains(&format!("`{name}`")))
        .collect();
    assert!(
        missing_from_doc.is_empty(),
        "这些检查项在代码里有、文档里没有：{missing_from_doc:?}"
    );

    // 反向：文档表格第一列出现的名字也必须是注册过的。
    let documented: Vec<&str> = doc
        .lines()
        .filter(|line| line.starts_with("| `"))
        .filter_map(|line| {
            let start = line.find('`')? + 1;
            let end = line[start..].find('`')? + start;
            Some(&line[start..end])
        })
        // 表头那一行的第一格是列名 `name`，不是检查项。
        .filter(|name| *name != "name")
        .collect();
    let unknown: Vec<&&str> = documented
        .iter()
        .filter(|name| !REGISTERED.contains(name))
        .collect();
    assert!(
        unknown.is_empty(),
        "文档里列了代码中不存在的检查项：{unknown:?}"
    );
}
