//! `er-control` 的单元测试（从 `main.rs` 拆出）。

use crate::connect::parse_pointer;
use crate::*;
use er_daemon::node::StoredDevice;

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|arg| arg.to_string()).collect()
}

fn temp_dir(tag: &str) -> PathBuf {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|delta| delta.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "er-control-test-{tag}-{}-{unique}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// Command dispatch: the sub-command is the first bare word, and neither a
/// flag value nor the configuration path may be mistaken for it.
#[test]
fn parse_command_ignores_flags_values_and_the_config_path() {
    let config = "/etc/easyremote/control.json";
    assert_eq!(
        parse_command(&args(&["--config", config]), config).expect("default"),
        Command::Connect
    );
    assert_eq!(
        parse_command(&args(&["--config", config, "devices"]), config).expect("devices"),
        Command::Devices
    );
    assert_eq!(
        parse_command(
            &args(&["--config", config, "connect", "--device", "duplex-host"]),
            config
        )
        .expect("connect"),
        Command::Connect,
        "the --device value must not be read as a command"
    );
    assert_eq!(
        parse_command(
            &args(&["--config", config, "connect", "--send-file", "/tmp/devices"]),
            config
        )
        .expect("connect with a path that looks like a command"),
        Command::Connect
    );
    assert_eq!(
        parse_command(
            &args(&["--config", config, "devices", "--expect-frames", "3"]),
            config
        )
        .expect("devices"),
        Command::Devices
    );
    let err = parse_command(&args(&["--config", config, "teleport"]), config)
        .expect_err("unknown command");
    assert_eq!(err.code, ErrorCode::ConfigInvalid);
    assert!(err.message.contains("teleport"));
}

#[test]
fn parse_pointer_accepts_normalised_pairs_and_rejects_the_rest() {
    assert_eq!(parse_pointer("0.25,0.75").expect("pair"), (0.25, 0.75));
    assert_eq!(parse_pointer("0,1").expect("edges"), (0.0, 1.0));
    assert_eq!(parse_pointer(" 0.5 , 0.5 ").expect("spaces"), (0.5, 0.5));

    for bad in [
        "",
        "0.5",
        "0.5,",
        ",0.5",
        "0.5,0.5,0.5",
        "a,0.5",
        "0.5,b",
        "1.5,0.5",
        "-0.1,0.5",
    ] {
        let err = parse_pointer(bad).expect_err("must be rejected");
        assert_eq!(err.code, ErrorCode::ConfigInvalid, "input {bad:?}");
    }
    assert!(parse_pointer("2,2")
        .unwrap_err()
        .message
        .contains("outside"));
    assert!(parse_pointer("0.5,0.5,0.5")
        .unwrap_err()
        .message
        .contains("x,y"));
}

#[test]
fn flag_extracts_only_wholly_matching_names() {
    let argv = args(&[
        "--config",
        "/etc/er.json",
        "connect",
        "--device",
        "host-1",
        "--duration",
        "12",
        "--clipboard",
        "",
    ]);
    assert_eq!(flag(&argv, "--device").as_deref(), Some("host-1"));
    assert_eq!(flag(&argv, "--duration").as_deref(), Some("12"));
    assert_eq!(flag(&argv, "--clipboard").as_deref(), Some(""));
    assert_eq!(flag(&argv, "--send-file"), None);
    assert_eq!(flag(&argv, "--config").as_deref(), Some("/etc/er.json"));
}

#[test]
fn controller_config_is_validated_and_derives_the_ws_url() {
    let dir = temp_dir("config");
    let good = dir.join("control.json");
    std::fs::write(
        &good,
        r#"{
            "server_url": "https://remote.example:8443/",
            "email": "owner@example.com",
            "password": "secret",
            "device_name": "controller-1",
            "data_dir": "/tmp/er-data",
            "receive_dir": "/tmp/er-recv",
            "approve_timeout_secs": 45,
            "session_secs": 7,
            "capture_source": "synthetic"
        }"#,
    )
    .expect("write config");
    let config = NodeConfig::load(&good).expect("valid config");
    assert_eq!(config.approve_timeout_secs, 45);
    assert_eq!(config.session_secs, 7);
    assert_eq!(
        config.capture_source,
        er_daemon::duplex::CaptureSourceKind::Synthetic
    );
    assert_eq!(
        config.ws_url(),
        "wss://remote.example:8443/api/v1/ws",
        "https must map to wss and the trailing slash must not double"
    );
    assert_eq!(
        config.identity_path(),
        PathBuf::from("/tmp/er-data/identity.json")
    );

    // A missing server_url falls back to the documented default, but an
    // explicitly blank one is a configuration error, not a silent default.
    let blank_server = dir.join("blank.json");
    std::fs::write(
        &blank_server,
        r#"{"server_url":"   ","email":"a@b.c","password":"p"}"#,
    )
    .expect("write");
    assert_eq!(
        NodeConfig::load(&blank_server)
            .expect_err("blank server_url")
            .code,
        ErrorCode::ConfigInvalid
    );

    let no_password = dir.join("no-password.json");
    std::fs::write(
        &no_password,
        r#"{"server_url":"http://127.0.0.1:9","email":"a@b.c"}"#,
    )
    .expect("write");
    assert_eq!(
        NodeConfig::load(&no_password)
            .expect_err("empty password")
            .code,
        ErrorCode::ConfigInvalid
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Identity and device token loading: a fresh data dir yields no token, a
/// saved one is reused, and a corrupt device.json is reported as a storage
/// error instead of silently re-enrolling.
#[test]
fn identity_and_device_token_loading() {
    let dir = temp_dir("identity");
    let identity_path = dir.join("identity.json");
    let identity = DeviceIdentity::load_or_create(&identity_path).expect("identity");
    assert!(identity_path.exists());
    assert!(
        StoredDevice::load(&dir).expect("absent").is_none(),
        "no device.json means this node has not enrolled yet"
    );

    let stored = StoredDevice {
        signing_key: None,
        fingerprint: None,
        device_id: "dev_placeholder".to_string(),
        device_name: "controller-1".to_string(),
        device_token: "tok_placeholder".to_string(),
    };
    stored.save(&dir).expect("save token");
    let reloaded = StoredDevice::load(&dir).expect("load").expect("present");
    assert_eq!(reloaded.device_token, "tok_placeholder");
    assert_eq!(reloaded.device_name, "controller-1");

    std::fs::write(StoredDevice::path(&dir), b"{\"device_id\": 1}").expect("corrupt");
    assert_eq!(
        StoredDevice::load(&dir).expect_err("corrupt").code,
        ErrorCode::InternalStorage
    );

    let reloaded_identity = DeviceIdentity::load_or_create(&identity_path).expect("reuse");
    assert_eq!(
        reloaded_identity.fingerprint(),
        identity.fingerprint(),
        "the controller identity must be stable across runs"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// 每个会被解析的参数，都必须在 `--help` 里出现。
///
/// 为什么值得钉：`VALUE_FLAGS` 是「哪些参数吃后面的值」的白名单，
/// 加新参数时很容易只改它、忘了改 USAGE——结果用户只能靠读源码发现这个参数存在。
/// 2026-11-30 查的时候，`stream` 子命令的 10 个参数全都不在 help 里。
#[test]
fn every_accepted_flag_is_documented_in_the_usage_block() {
    let mut missing = Vec::new();
    for flag in VALUE_FLAGS {
        if !USAGE.contains(flag) {
            missing.push(*flag);
        }
    }
    assert!(
        missing.is_empty(),
        "这些参数会被解析但 --help 里没有：{missing:?}"
    );
}

/// `--help` 必须列出全部三个子命令（`devices` / `connect` / `stream`）。
///
/// `stream` 是调试壳，但它确实存在——不写进 help 只会让人以为没有。
#[test]
fn the_usage_block_names_every_sub_command() {
    for command in ["devices", "connect", "stream"] {
        assert!(USAGE.contains(command), "--help 里没有子命令 {command}");
    }
}
