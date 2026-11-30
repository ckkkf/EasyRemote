//! `er-hostd` 的单元测试（从 `main.rs` 拆出）。

use crate::*;
use er_daemon::node::StoredDevice;

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|delta| delta.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "er-hostd-test-{tag}-{}-{unique}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

#[test]
fn parse_args_dispatches_every_documented_form() {
    assert_eq!(
        parse_args(&["--print-config".to_string()]),
        Ok(Action::PrintConfig)
    );
    assert_eq!(
        parse_args(&["--config".to_string(), "/tmp/hostd.json".to_string()]),
        Ok(Action::Run(std::path::PathBuf::from("/tmp/hostd.json")))
    );
    assert_eq!(parse_args(&["--help".to_string()]), Ok(Action::Help));
    assert_eq!(parse_args(&["-h".to_string()]), Ok(Action::Help));
    assert!(parse_args(&[]).is_err(), "no arguments must be an error");
    assert!(parse_args(&["--config".to_string()]).is_err());
    assert!(
        parse_args(&["--config".to_string(), "--verbose".to_string()]).is_err(),
        "a flag is not a path"
    );
    assert_eq!(
        parse_args(&["--print-config".to_string(), "--config".to_string()]),
        Ok(Action::PrintConfig),
        "--print-config wins over an incomplete --config"
    );
}

#[test]
fn config_file_is_loaded_and_validated() {
    let dir = temp_dir("config");
    let good = dir.join("host.json");
    std::fs::write(
        &good,
        r#"{
            "server_url": "http://127.0.0.1:8080",
            "email": "owner@example.com",
            "password": "secret",
            "device_name": "host-1",
            "data_dir": "/tmp/er-data",
            "receive_dir": "/tmp/er-recv",
            "capture_width": 640,
            "capture_height": 360,
            "capture_fps": 20
        }"#,
    )
    .expect("write config");
    let config = NodeConfig::load(&good).expect("valid config");
    assert_eq!(config.device_name, "host-1");
    assert_eq!((config.capture_width, config.capture_height), (640, 360));
    assert_eq!(config.capture_fps, 20);
    assert!(config.auto_approve, "auto_approve defaults to true");
    assert!(
        !config.clipboard_allow_remote_write,
        "clipboard writes stay off by default"
    );
    assert_eq!(config.ws_url(), "ws://127.0.0.1:8080/api/v1/ws");

    let malformed = dir.join("malformed.json");
    std::fs::write(&malformed, "{ not json").expect("write malformed");
    assert_eq!(
        NodeConfig::load(&malformed).expect_err("malformed").code,
        ErrorCode::ConfigInvalid
    );

    let odd = dir.join("odd.json");
    std::fs::write(
        &odd,
        r#"{"email":"a@b.c","password":"p","capture_width":641,"capture_height":360}"#,
    )
    .expect("write odd");
    assert_eq!(
        NodeConfig::load(&odd).expect_err("odd width").code,
        ErrorCode::ConfigInvalid
    );

    let missing = dir.join("absent.json");
    assert_eq!(
        NodeConfig::load(&missing).expect_err("absent").code,
        ErrorCode::ConfigInvalid
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn idle_timeout_is_parsed_bounded_and_optional() {
    let dir = temp_dir("idle-config");
    // Missing key: the documented default keeps the bound on.
    let defaulted = dir.join("default.json");
    std::fs::write(
        &defaulted,
        r#"{"email":"a@b.c","password":"p","device_name":"h"}"#,
    )
    .expect("write default");
    let config = NodeConfig::load(&defaulted).expect("defaults");
    assert_eq!(
        config.idle_timeout_secs, 45,
        "a config without idle_timeout_secs must still bound a silent peer"
    );
    assert_eq!(
        duplex_idle_timeout(&config),
        Some(std::time::Duration::from_secs(45))
    );

    // 0 explicitly disables the bound (documented warning path).
    let disabled = dir.join("disabled.json");
    std::fs::write(
        &disabled,
        r#"{"email":"a@b.c","password":"p","device_name":"h","idle_timeout_secs":0}"#,
    )
    .expect("write disabled");
    let config = NodeConfig::load(&disabled).expect("disabled bound");
    assert_eq!(config.idle_timeout_secs, 0);
    assert_eq!(duplex_idle_timeout(&config), None);

    // An absurd bound is a configuration error, not a silent clamp.
    let absurd = dir.join("absurd.json");
    std::fs::write(
        &absurd,
        r#"{"email":"a@b.c","password":"p","device_name":"h","idle_timeout_secs":86400}"#,
    )
    .expect("write absurd");
    assert_eq!(
        NodeConfig::load(&absurd).expect_err("absurd bound").code,
        ErrorCode::ConfigInvalid
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn device_token_round_trips_through_a_0600_file() {
    let dir = temp_dir("device");
    assert!(
        StoredDevice::load(&dir).expect("absent token").is_none(),
        "a fresh data dir has no device token"
    );
    let stored = StoredDevice {
        device_id: "dev_placeholder".to_string(),
        device_name: "host-1".to_string(),
        device_token: "tok_placeholder".to_string(),
        signing_key: None,
        fingerprint: None,
    };
    stored.save(&dir).expect("save");
    let loaded = StoredDevice::load(&dir).expect("load").expect("stored");
    assert_eq!(loaded.device_id, "dev_placeholder");
    assert_eq!(loaded.device_token, "tok_placeholder");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(StoredDevice::path(&dir))
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            mode, 0o600,
            "the device token file must not be group/world readable"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn device_identity_is_created_once_and_reused() {
    let dir = temp_dir("identity");
    let path = dir.join("identity.json");
    let first = er_crypto::identity::DeviceIdentity::load_or_create(&path).expect("create");
    let second = er_crypto::identity::DeviceIdentity::load_or_create(&path).expect("reload");
    assert_eq!(
        first.fingerprint(),
        second.fingerprint(),
        "an existing identity must be reused, never regenerated"
    );
    assert_ne!(
        er_crypto::identity::DeviceIdentity::generate().fingerprint(),
        first.fingerprint()
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// `--print-config` 打印的是 `NodeConfig::default()`。
///
/// 模板**故意**不填邮箱与密码（默认口令是安全问题），所以它本身通不过校验。
/// 这条用例钉住的是更精确的不变量：**除了那两个必须由用户填的字段，
/// 模板里其它每一个字段都已经是合法值**。
///
/// 为什么值得钉：如果哪天某个默认值变成非法（比如 fps 越界、capture 尺寸奇数），
/// 用户照着模板只填邮箱密码仍然起不来，而错误只会出现在运行时——
/// 「模板与校验不一致」是最难查的一类配置问题。
#[test]
fn the_template_only_needs_credentials_before_it_validates() {
    let config = er_daemon::node::NodeConfig::default();

    // 1) 原样必须**只**因为缺凭据而失败（不是别的字段坏了）。
    let error = config.validate().expect_err("空凭据的模板不该通过校验");
    assert!(
        error.message.contains("email and password"),
        "模板的默认失败原因应当是缺凭据，实际是：{}",
        error.message
    );

    // 2) 只补凭据，其它一个字都不改，就必须通过。
    let with_credentials = er_daemon::node::NodeConfig {
        email: "user@example.com".to_string(),
        password: "placeholder-not-a-real-password".to_string(),
        ..er_daemon::node::NodeConfig::default()
    };
    with_credentials
        .validate()
        .expect("补上凭据之后，模板里的其它字段都必须是合法的");
}

/// 模板经过一次「序列化 → 解析」之后仍然等价，并且仍然能通过校验。
///
/// 用户拿到模板会改几个字段再保存成文件；如果序列化出来的键名与解析器期望的不一致，
/// 这一步就会静默丢字段（serde 默认忽略未知字段），表现为「我明明配了但没生效」。
#[test]
fn the_template_round_trips_through_json_without_losing_fields() {
    let original = er_daemon::node::NodeConfig {
        email: "user@example.com".to_string(),
        password: "placeholder-not-a-real-password".to_string(),
        ..er_daemon::node::NodeConfig::default()
    };
    let text = serde_json::to_string_pretty(&original).expect("serialise");
    let parsed: er_daemon::node::NodeConfig =
        serde_json::from_str(&text).expect("模板必须能被自己解析回去");
    parsed.validate().expect("round-trip 之后仍要通过校验");

    // 再序列化一次必须逐字节相同：有差异就说明有字段在 round-trip 里丢了或被改写。
    let again = serde_json::to_string_pretty(&parsed).expect("serialise again");
    assert_eq!(text, again, "模板 round-trip 之后发生了变化");
}

/// 签名密钥要能存下来再读回去——它是**一次性**的，丢了就得重新注册设备。
#[test]
fn the_signing_key_round_trips_through_the_credential_file() {
    let dir = std::env::temp_dir().join(format!(
        "er-hostd-cred-{}",
        er_core::ids::Id128::generate().encode()
    ));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let stored = StoredDevice {
        device_id: "dev_placeholder".to_string(),
        device_name: "办公室 Mac".to_string(),
        device_token: "tok_placeholder".to_string(),
        signing_key: Some("sk_placeholder".to_string()),
        fingerprint: Some("fp_placeholder".to_string()),
    };
    stored.save(&dir).expect("save");
    let loaded = StoredDevice::load(&dir).expect("load").expect("present");
    assert_eq!(loaded.signing_key.as_deref(), Some("sk_placeholder"));
    assert_eq!(loaded.fingerprint.as_deref(), Some("fp_placeholder"));
    std::fs::remove_dir_all(&dir).ok();
}

/// 老版本写下的 `device.json` 没有 `signing_key`：读出来是 None，不是报错。
#[test]
fn an_old_credential_file_without_a_signing_key_still_loads() {
    let dir = std::env::temp_dir().join(format!(
        "er-hostd-old-{}",
        er_core::ids::Id128::generate().encode()
    ));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let legacy = serde_json::json!({
        "device_id": "dev_placeholder",
        "device_name": "旧机器",
        "device_token": "tok_placeholder"
    });
    std::fs::write(
        dir.join("device.json"),
        serde_json::to_vec(&legacy).expect("encode"),
    )
    .expect("write");
    let loaded = StoredDevice::load(&dir).expect("load").expect("present");
    assert_eq!(
        loaded.signing_key, None,
        "老凭据没有密钥就不签，但必须还能用"
    );
    std::fs::remove_dir_all(&dir).ok();
}
