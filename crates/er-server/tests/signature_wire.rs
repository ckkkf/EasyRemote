//! 真实进程 + 真实客户端：`require_signature=true` 下签名到底能不能过。
//!
//! 前面几条用例分别证明了「算出来的头能解析」「中间件接受签好的头」「头真的发出去」。
//! 这条把三者放进**同一个进程树**：起真的 `er-server` 二进制、真的 `ControlClient`、
//! 真的 HTTP——因为「每段都通」和「整条链通」是两件事。

use std::process::{Child, Command};
use std::time::Duration;

const JWT_SECRET: &str = "signature-wire-jwt-secret-0123456789";
const TICKET_SECRET: &str = "signature-wire-ticket-secret-0123456789";

struct Replica {
    child: Child,
}

impl Drop for Replica {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.local_addr().expect("addr").port()
}

fn replace_database(url: &str, name: &str) -> String {
    let base = url.rsplit_once('/').map(|(head, _)| head).unwrap_or(url);
    format!("{base}/{name}")
}

/// 起一个真服务端，返回它的地址。两个加固开关由调用方决定。
async fn start_server(require_signature: bool, require_fingerprint: bool) -> (String, Replica) {
    let admin_url = std::env::var("ER_TEST_DATABASE_URL")
        .expect("ER_TEST_DATABASE_URL must be set for the signature wire test");
    let redis_url = std::env::var("ER_TEST_REDIS_URL")
        .expect("ER_TEST_REDIS_URL must be set for the signature wire test");
    let db_name = format!(
        "t_sigwire_{}",
        er_core::ids::Id128::generate()
            .encode()
            .to_ascii_lowercase()
    );
    let admin = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&admin_url)
        .await
        .expect("admin connection");
    sqlx::query(&format!("CREATE DATABASE \"{db_name}\" "))
        .execute(&admin)
        .await
        .expect("create database");
    admin.close().await;

    let port = free_port();
    let dir = std::env::temp_dir().join(format!("er-sigwire-{db_name}"));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let config_path = dir.join("server.json");
    let config = serde_json::json!({
        "bind": format!("127.0.0.1:{port}"),
        "database_url": replace_database(&admin_url, &db_name),
        "redis_url": redis_url,
        "jwt_secret": JWT_SECRET,
        "ticket_secret": TICKET_SECRET,
        "relay_enabled": false,
        "require_approval": true,
        // 这条用例只看签名：验证码与限流在别的用例里覆盖。
        "captcha_required": false,
        "login_rate_limit": 10_000,
        "captcha_rate_limit": 10_000,
        "require_signature": require_signature,
        "require_fingerprint": require_fingerprint,
        "log_level": "warn",
        "log_json": false,
    });
    std::fs::write(
        &config_path,
        serde_json::to_vec_pretty(&config).expect("config"),
    )
    .expect("write config");

    let child = Command::new(env!("CARGO_BIN_EXE_er-server"))
        .arg("--config")
        .arg(&config_path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn er-server");
    let base_url = format!("http://127.0.0.1:{port}");
    let replica = Replica { child };
    wait_ready(&base_url).await;
    (base_url, replica)
}

async fn wait_ready(base_url: &str) {
    let client = reqwest::Client::new();
    let url = format!("{base_url}/api/v1/healthz");
    for _ in 0..100 {
        if let Ok(response) = client.get(&url).send().await {
            if response.status().is_success() {
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("server never became healthy");
}

/// 注册一个用户，返回 access token。
async fn register_user(base_url: &str, email: &str) -> String {
    let client = reqwest::Client::new();
    let body = serde_json::json!({
        "email": email,
        "password": "correct horse battery",
        "display_name": "签名测试"
    });
    let response: serde_json::Value = client
        .post(format!("{base_url}/api/v1/auth/register"))
        .json(&body)
        .send()
        .await
        .expect("register")
        .json()
        .await
        .expect("register json");
    response["access_token"]
        .as_str()
        .expect("access token")
        .to_string()
}

/// 注册一台设备，返回 (device_id, device_token, signing_key)。
async fn register_device(base_url: &str, access: &str) -> (String, String, String) {
    let client = reqwest::Client::new();
    let body = serde_json::json!({
        "name": "签名机",
        "public_key": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "capabilities": er_proto::capability::Capabilities::baseline(
            er_proto::capability::Platform::Macos
        ),
        "os_version": "15.0"
    });
    let response: serde_json::Value = client
        .post(format!("{base_url}/api/v1/devices"))
        .bearer_auth(access)
        .json(&body)
        .send()
        .await
        .expect("register device")
        .json()
        .await
        .expect("device json");
    let device_id = response["device"]["id"]
        .as_str()
        .expect("device id")
        .to_string();
    let device_token = response["device_token"]
        .as_str()
        .expect("device token")
        .to_string();
    let signing_key = response["signing_key"]
        .as_str()
        .expect("signing key")
        .to_string();
    (device_id, device_token, signing_key)
}

fn create_request() -> er_proto::api::SessionCreateRequest {
    er_proto::api::SessionCreateRequest {
        target_device_id: er_core::ids::DeviceId::generate(),
        mode: er_proto::api::SessionMode::Control,
        reason: None,
        permissions: None,
    }
}

#[tokio::test]
async fn a_real_hostd_style_client_passes_signature_enforcement() {
    let (base_url, _replica) = start_server(true, false).await;
    let access = register_user(&base_url, "sigwire@example.com").await;
    let (device_id, device_token, signing_key) = register_device(&base_url, &access).await;
    assert!(!signing_key.is_empty(), "注册必须下发签名密钥");

    // ① 不签名：中间件就该拦下（ER-1011）。
    let mut unsigned = er_control_client::ControlClient::new(&base_url).expect("client");
    unsigned.set_device_token(device_token.clone());
    let err = unsigned
        .create_session(create_request())
        .await
        .expect_err("未签名的设备请求必须被拒");
    assert_eq!(
        err.code,
        er_core::error::ErrorCode::AuthSignatureInvalid,
        "应当是签名错误而不是别的：{err:?}"
    );

    // ② 签上：必须过中间件（业务上会因目标设备不存在而 404，那不是签名问题）。
    let mut signed = er_control_client::ControlClient::new(&base_url).expect("client");
    signed.set_device_token(device_token);
    signed.set_signing_key(device_id, signing_key);
    let err = signed
        .create_session(create_request())
        .await
        .expect_err("目标设备是随机 id，业务上必然失败");
    assert_ne!(
        err.code,
        er_core::error::ErrorCode::AuthSignatureInvalid,
        "签名正确就不该报签名错误：{err:?}"
    );
}

#[tokio::test]
async fn a_real_hostd_style_client_passes_fingerprint_enforcement() {
    let (base_url, _replica) = start_server(false, true).await;
    let access = register_user(&base_url, "fpwire@example.com").await;
    let (device_id, device_token, _signing_key) = register_device(&base_url, &access).await;

    // 注册响应里带指纹——客户端要把它存下来。
    let fingerprint = device_fingerprint(&base_url, &access, &device_id).await;
    assert!(!fingerprint.is_empty(), "注册必须下发指纹");

    // ① 不带指纹：403（令牌换机器就失效）。
    let mut anonymous = er_control_client::ControlClient::new(&base_url).expect("client");
    anonymous.set_device_token(device_token.clone());
    let err = anonymous
        .create_session(create_request())
        .await
        .expect_err("没有指纹的设备请求必须被拒");
    assert_eq!(
        err.code,
        er_core::error::ErrorCode::AuthForbidden,
        "应当是「无权使用该令牌」而不是别的：{err:?}"
    );

    // ② 带上指纹：过中间件（业务上 404，不是权限问题）。
    let mut known = er_control_client::ControlClient::new(&base_url).expect("client");
    known.set_device_token(device_token);
    known.set_fingerprint(fingerprint);
    let err = known
        .create_session(create_request())
        .await
        .expect_err("目标设备是随机 id，业务上必然失败");
    assert_ne!(
        err.code,
        er_core::error::ErrorCode::AuthForbidden,
        "指纹正确就不该报权限错误：{err:?}"
    );
}

/// 两个开关同时打开：两个都做对了才放行。
#[tokio::test]
async fn both_enforcements_together_still_let_a_correct_client_through() {
    let (base_url, _replica) = start_server(true, true).await;
    let access = register_user(&base_url, "bothwire@example.com").await;
    let (device_id, device_token, signing_key) = register_device(&base_url, &access).await;
    let fingerprint = device_fingerprint(&base_url, &access, &device_id).await;

    let mut client = er_control_client::ControlClient::new(&base_url).expect("client");
    client.set_device_token(device_token);
    client.set_signing_key(device_id, signing_key);
    client.set_fingerprint(fingerprint);
    let err = client
        .create_session(create_request())
        .await
        .expect_err("目标设备是随机 id，业务上必然失败");
    assert!(
        !matches!(
            err.code,
            er_core::error::ErrorCode::AuthSignatureInvalid
                | er_core::error::ErrorCode::AuthForbidden
        ),
        "签名与指纹都对，就不该卡在这两个上：{err:?}"
    );
}

/// 读一台设备的指纹（`GET /devices` 里的 `fingerprint` 字段）。
async fn device_fingerprint(base_url: &str, access: &str, device_id: &str) -> String {
    let client = reqwest::Client::new();
    let response: serde_json::Value = client
        .get(format!("{base_url}/api/v1/devices"))
        .bearer_auth(access)
        .send()
        .await
        .expect("list devices")
        .json()
        .await
        .expect("devices json");
    let items = response["items"].as_array().cloned().unwrap_or_default();
    items
        .iter()
        .find(|item| item["id"].as_str() == Some(device_id))
        .and_then(|item| item["fingerprint"].as_str())
        .unwrap_or_default()
        .to_string()
}
