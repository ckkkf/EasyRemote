//! 两个**真实进程**的副本：共享同一 Postgres 与 Redis，验证跨副本信令（P1 Gate）。
//!
//! 与 `multi_instance.rs` 的区别：那边是同进程两个 AppState，这边各自 `exec` 一个
//! `er-server` 二进制，连同一个库、同一个 Redis——这才是部署形态。

use er_proto::control::{SignalClientToServer, SignalServerToClient};
use er_server::ws::{decode_server_signal, encode_signal};
use futures_util::{SinkExt, StreamExt};
use std::net::TcpListener;
use std::process::{Child, Command};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

type WsClient = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.local_addr().expect("addr").port()
}

fn base_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

struct Replica {
    child: Child,
}

impl Drop for Replica {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

async fn wait_ready(port: u16) {
    let client = reqwest::Client::new();
    let url = format!("{}/api/v1/healthz", base_url(port));
    for _ in 0..100 {
        if let Ok(response) = client.get(&url).send().await {
            if response.status().is_success() {
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("replica on {port} never became healthy");
}

fn write_config(
    dir: &std::path::Path,
    name: &str,
    port: u16,
    database_url: &str,
    redis_url: &str,
) -> std::path::PathBuf {
    let path = dir.join(format!("{name}.json"));
    let config = serde_json::json!({
        "bind": format!("127.0.0.1:{port}"),
        "database_url": database_url,
        "redis_url": redis_url,
        "jwt_secret": "two-process-jwt-secret-0123456789",
        "ticket_secret": "two-process-ticket-secret-0123456789",
        "relay_enabled": false,
        "require_approval": true,
        // 这个用例只验证跨进程信令，验证码与限流在别的用例里覆盖。
        "captcha_required": false,
        "login_rate_limit": 10_000,
        "captcha_rate_limit": 10_000,
        "log_level": "warn",
        "log_json": false,
    });
    std::fs::write(&path, serde_json::to_vec_pretty(&config).expect("config"))
        .expect("write config");
    path
}

fn spawn(config: &std::path::Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_er-server"))
        .arg("--config")
        .arg(config)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn er-server")
}

async fn connect_ws(port: u16, token: &str) -> WsClient {
    let mut request = format!("ws://127.0.0.1:{port}/api/v1/ws")
        .into_client_request()
        .expect("request");
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {token}").parse().expect("header"),
    );
    let (socket, _) = connect_async(request).await.expect("websocket");
    socket
}

async fn hello(socket: &mut WsClient, device_id: er_core::ids::DeviceId, token: &str) {
    let bytes = encode_signal(&SignalClientToServer::Hello {
        device_id,
        device_token: token.to_string(),
        protocol_version: 1,
    });
    socket.send(Message::Binary(bytes)).await.expect("hello");
    for _ in 0..10 {
        if matches!(
            next_signal(socket).await,
            SignalServerToClient::Welcome { .. }
        ) {
            return;
        }
    }
    panic!("no welcome");
}

async fn next_signal(socket: &mut WsClient) -> SignalServerToClient {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .expect("signal timeout")
            .expect("stream ended")
            .expect("ws error");
        match message {
            Message::Binary(bytes) => return decode_server_signal(&bytes).expect("decode"),
            Message::Text(text) => return serde_json::from_str(&text).expect("json"),
            Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
            Message::Close(frame) => panic!("unexpected close: {frame:?}"),
        }
    }
}

#[tokio::test]
async fn two_processes_share_state_and_signalling() {
    // 独立数据库，避免和同进程测试互相污染。
    let admin_url = std::env::var("ER_TEST_DATABASE_URL")
        .expect("ER_TEST_DATABASE_URL must be set for the two-process test");
    let redis_url = std::env::var("ER_TEST_REDIS_URL")
        .expect("ER_TEST_REDIS_URL must be set for the two-process test");
    let db_name = format!(
        "t_proc_{}",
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

    // 用同一个库构造两个副本的连接串（替换路径部分）。
    let database_url = replace_database(&admin_url, &db_name);
    let dir = std::env::temp_dir().join(format!("er-two-proc-{db_name}"));
    std::fs::create_dir_all(&dir).expect("temp dir");

    let port_a = free_port();
    let port_b = free_port();
    let config_a = write_config(&dir, "a", port_a, &database_url, &redis_url);
    let config_b = write_config(&dir, "b", port_b, &database_url, &redis_url);
    let _replica_a = Replica {
        child: spawn(&config_a),
    };
    let _replica_b = Replica {
        child: spawn(&config_b),
    };
    wait_ready(port_a).await;
    wait_ready(port_b).await;

    let client = reqwest::Client::new();
    // 注册账号（副本 A）。
    let register: serde_json::Value = client
        .post(format!("{}/api/v1/auth/register", base_url(port_a)))
        .json(&serde_json::json!({
            "email": "two@example.com",
            "password": "password-123",
            "display_name": "Two",
        }))
        .send()
        .await
        .expect("register")
        .json()
        .await
        .expect("register json");
    let access = register["access_token"]
        .as_str()
        .expect("access")
        .to_string();

    // 两台设备都注册在副本 A。
    let mut devices = Vec::new();
    for name in ["Host", "Controller"] {
        // 两台设备必须有**不同的公钥**：服务端现在会拒绝同一个公钥注册第二次
        // （DeviceAlreadyBound，见 registering_the_same_public_key_twice_is_rejected）。
        // 末尾保留 'A' 以保证 base64 解码成干净的 32 字节。
        let public_key = if name == "Host" {
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
        } else {
            "BAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
        };
        let device: serde_json::Value = client
            .post(format!("{}/api/v1/devices", base_url(port_a)))
            .bearer_auth(&access)
            .json(&serde_json::json!({
                "name": name,
                "public_key": public_key,
                "capabilities": {
                    "platform": "macos", "os_version": "15", "arch": "aarch64",
                    "app_version": "0.1.0", "can_host": true, "can_control": true,
                    "capture_backends": [], "encoders": [], "decoders": [],
                    "audio_capture": false, "audio_playback": false,
                    "clipboard_text": false, "clipboard_image": false,
                    "file_transfer": true, "gamepad": false,
                    "multiple_displays": false, "hardware_cursor": false
                },
            }))
            .send()
            .await
            .expect("register device")
            .json()
            .await
            .expect("device json");
        devices.push(device);
    }
    let host = &devices[0];
    let controller = &devices[1];
    let host_id: er_core::ids::DeviceId = host["device"]["id"].as_str().unwrap().parse().unwrap();
    let controller_id: er_core::ids::DeviceId = controller["device"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let host_token = host["device_token"].as_str().unwrap().to_string();
    let controller_token = controller["device_token"].as_str().unwrap().to_string();

    // 被控端连 A，主控端连 B。
    let mut host_ws = connect_ws(port_a, &host_token).await;
    hello(&mut host_ws, host_id, &host_token).await;
    let mut controller_ws = connect_ws(port_b, &controller_token).await;
    hello(&mut controller_ws, controller_id, &controller_token).await;

    // 主控端在 A 上建会话。
    let session: serde_json::Value = client
        .post(format!("{}/api/v1/sessions", base_url(port_a)))
        .bearer_auth(&controller_token)
        .json(&serde_json::json!({ "target_device_id": host_id.to_string(), "mode": "control" }))
        .send()
        .await
        .expect("create session")
        .json()
        .await
        .expect("session json");
    let session_id: er_core::ids::SessionId = session["id"].as_str().unwrap().parse().unwrap();

    // 被控端在 A 上批准；状态必须跨进程送到 B 上的主控端。
    let approve = client
        .post(format!(
            "{}/api/v1/sessions/{session_id}/approve",
            base_url(port_a)
        ))
        .bearer_auth(&host_token)
        .send()
        .await
        .expect("approve");
    assert!(
        approve.status().is_success(),
        "approve failed: {:?}",
        approve.status()
    );

    for _ in 0..20 {
        if let SignalServerToClient::SessionState {
            session_id: id,
            state,
            ..
        } = next_signal(&mut controller_ws).await
        {
            if id == session_id {
                assert_eq!(state, er_proto::api::SessionState::Approved);
                return;
            }
        }
    }
    panic!("session state never crossed the process boundary");
}

/// 把连接串里的库名替换成测试库。
fn replace_database(url: &str, database: &str) -> String {
    let (head, _) = url.rsplit_once('/').expect("database url with a path");
    format!("{head}/{database}")
}
