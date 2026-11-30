//! 多副本：两个 AppState 共享同一份 Postgres（同 schema）与 Redis，
//! 验证「设备连在副本 A、消息产生在副本 B」时信令仍能送达（P1-T9）。

#[path = "support/mod.rs"]
mod support;

use axum::http::StatusCode;
use er_core::ids::{DeviceId, SessionId};
use er_proto::api::SessionState;
use er_proto::control::{SignalClientToServer, SignalServerToClient};
use er_server::ws::{decode_server_signal, encode_signal};
use futures_util::{SinkExt, StreamExt};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

type WsClient = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn serve(state: er_server::AppState) -> SocketAddr {
    let router = support::router(&state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    addr
}

async fn connect(addr: SocketAddr, token: &str) -> WsClient {
    let mut request = format!("ws://{addr}/api/v1/ws")
        .into_client_request()
        .expect("request");
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {token}").parse().expect("header"),
    );
    let (socket, response) = connect_async(request).await.expect("websocket connect");
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    socket
}

async fn send_hello(socket: &mut WsClient, device: DeviceId, token: &str) {
    let bytes = encode_signal(&SignalClientToServer::Hello {
        device_id: device,
        device_token: token.to_string(),
        protocol_version: 1,
    });
    socket
        .send(Message::Binary(bytes))
        .await
        .expect("send hello");
}

/// 读到 Welcome 为止（中间可能有 Presence 快照）。
async fn wait_for_welcome(socket: &mut WsClient) {
    for _ in 0..10 {
        let signal = next_signal(socket).await;
        if matches!(signal, SignalServerToClient::Welcome { .. }) {
            return;
        }
    }
    panic!("welcome never arrived");
}

async fn next_signal(socket: &mut WsClient) -> SignalServerToClient {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .expect("signal timeout")
            .expect("stream ended")
            .expect("websocket error");
        match message {
            Message::Binary(bytes) => return decode_server_signal(&bytes).expect("decode"),
            Message::Text(text) => return serde_json::from_str(&text).expect("json"),
            Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
            Message::Close(frame) => panic!("unexpected close: {frame:?}"),
        }
    }
}

/// 等一条指定会话的状态变更。
async fn wait_for_session_state(socket: &mut WsClient, session: SessionId) -> SessionState {
    for _ in 0..20 {
        match next_signal(socket).await {
            SignalServerToClient::SessionState {
                session_id, state, ..
            } if session_id == session => return state,
            _ => continue,
        }
    }
    panic!("session state never crossed the replica boundary");
}

#[tokio::test]
async fn session_state_crosses_replica_boundary() {
    // 两个副本共享同一个 schema（同一份数据）与同一个 Redis。
    let schema = format!(
        "t_multi_{}",
        er_core::ids::Id128::generate()
            .encode()
            .to_ascii_lowercase()
    );
    let db_a = er_server::db::Db::for_test_in(&schema).await.expect("db a");
    let db_b = er_server::db::Db::for_test_in(&schema).await.expect("db b");
    let state_a = er_server::AppState::with_db(support::config(), db_a)
        .await
        .expect("state a");
    let state_b = er_server::AppState::with_db(support::config(), db_b)
        .await
        .expect("state b");
    assert_ne!(
        state_a.hub.replica_id(),
        state_b.hub.replica_id(),
        "two replicas must have distinct ids"
    );

    let api_a = support::router(&state_a);
    let addr_a = serve(state_a.clone()).await;
    let addr_b = serve(state_b.clone()).await;

    // 账号与两台设备都注册在副本 A。
    let pair = support::register_user(&api_a, "multi@example.com").await;
    let host = support::register_device(
        &api_a,
        &pair.access_token,
        "Host",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let controller = support::register_device(
        &api_a,
        &pair.access_token,
        "Controller",
        er_proto::capability::Platform::Windows,
    )
    .await;

    // 被控端连副本 A，主控端连副本 B。
    let mut host_ws = connect(addr_a, &host.device_token).await;
    send_hello(&mut host_ws, host.device.id, &host.device_token).await;
    wait_for_welcome(&mut host_ws).await;

    let mut controller_ws = connect(addr_b, &controller.device_token).await;
    send_hello(
        &mut controller_ws,
        controller.device.id,
        &controller.device_token,
    )
    .await;
    wait_for_welcome(&mut controller_ws).await;

    // 主控端在副本 A 上建会话（pending）。
    let (status, body) = support::call(
        &api_a,
        support::request(
            "POST",
            "/api/v1/sessions",
            Some(&controller.device_token),
            Some(serde_json::json!({
                "target_device_id": host.device.id,
                "mode": "control",
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create session: {body}");
    let session: SessionId = body["id"]
        .as_str()
        .expect("session id")
        .parse()
        .expect("id");

    // 被控端（副本 A）批准；SessionState 必须送到副本 B 上的主控端 socket。
    let (status, _) = support::call(
        &api_a,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{session}/approve"),
            Some(&host.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let state = wait_for_session_state(&mut controller_ws, session).await;
    assert_eq!(state, SessionState::Approved);

    // presence 也是全局的：副本 B 能看到连在副本 A 上的被控端在线。
    assert!(
        state_b.is_online(host.device.id).await,
        "presence must be shared"
    );
}

#[tokio::test]
async fn maintenance_lock_is_exclusive_across_replicas() {
    let db_a = er_server::db::Db::for_test().await.expect("db a");
    let db_b = er_server::db::Db::for_test().await.expect("db b");
    let state_a = er_server::AppState::with_db(support::config(), db_a)
        .await
        .expect("state a");
    let state_b = er_server::AppState::with_db(support::config(), db_b)
        .await
        .expect("state b");

    // 用**带后缀**的键：生产键 LOCK_MAINTENANCE 是全局的，任何一台在跑的服务
    // （包括压测时另起的那个）都会周期性抢它——用它测「互斥」会被外部实例干扰，
    // 表现为随机失败。这里只验 acquire_lock 的 SET NX 语义，键名加后缀即可。
    let key = format!(
        "{}:test:{}",
        er_server::redis_keys::LOCK_MAINTENANCE,
        er_core::ids::Id128::generate().encode()
    );
    let key = key.as_str();
    let ttl = er_server::redis_keys::TTL_MAINTENANCE_LOCK;
    assert!(state_a.redis.acquire_lock(key, ttl).await.expect("lock a"));
    assert!(
        !state_b.redis.acquire_lock(key, ttl).await.expect("lock b"),
        "the second replica must not run the sweep while the lock is held"
    );

    // 释放后另一个副本能接手（选主不是永久独占）。
    let _ = state_a.redis.del(key).await;
    assert!(state_b.redis.acquire_lock(key, ttl).await.expect("lock b2"));
    let _ = state_b.redis.del(key).await;
}
