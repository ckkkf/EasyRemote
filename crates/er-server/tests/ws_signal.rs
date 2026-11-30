//! Real WebSocket signalling tests against a live axum server.

#[path = "support/mod.rs"]
mod support;

use axum::http::StatusCode;
use er_core::error::ErrorCode;
use er_core::ids::DeviceId;
use er_proto::api::{CandidateDto, SessionState};
use er_proto::control::{SignalClientToServer, SignalServerToClient};
use er_server::util::now_ms;
use er_server::ws::{decode_server_signal, encode_signal};
use futures_util::{SinkExt, StreamExt};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

type WsClient = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn start_server(state: &er_server::AppState) -> SocketAddr {
    let router = support::router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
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

async fn send_signal(socket: &mut WsClient, signal: &SignalClientToServer) {
    let bytes = encode_signal(signal);
    assert!(!bytes.is_empty(), "encoded signal must not be empty");
    socket
        .send(Message::Binary(bytes))
        .await
        .expect("send signal");
}

async fn next_signal(socket: &mut WsClient) -> SignalServerToClient {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(3), socket.next())
            .await
            .expect("signal timeout")
            .expect("stream ended")
            .expect("websocket error");
        match message {
            Message::Binary(bytes) => {
                return decode_server_signal(&bytes).expect("decode server signal")
            }
            Message::Text(text) => return serde_json::from_str(&text).expect("json signal"),
            Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
            Message::Close(frame) => panic!("unexpected close: {frame:?}"),
        }
    }
}

fn hello(device_id: DeviceId, token: &str) -> SignalClientToServer {
    SignalClientToServer::Hello {
        device_id,
        device_token: token.to_string(),
        protocol_version: 1,
    }
}

#[tokio::test]
async fn presence_approval_candidates_and_end_over_real_websockets() {
    let state = support::state_with_relay().await;
    let relay = state.relay.clone().expect("relay");
    tokio::spawn(std::sync::Arc::clone(&relay).run());
    let api = support::router(&state);
    let addr = start_server(&state).await;

    let pair = support::register_user(&api, "ws@example.com").await;
    let host = support::register_device(
        &api,
        &pair.access_token,
        "WS Host",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let controller = support::register_device(
        &api,
        &pair.access_token,
        "WS Controller",
        er_proto::capability::Platform::Windows,
    )
    .await;

    let mut host_socket = connect(addr, &host.device_token).await;
    send_signal(&mut host_socket, &hello(host.device.id, &host.device_token)).await;
    match next_signal(&mut host_socket).await {
        SignalServerToClient::Welcome {
            device_id,
            heartbeat_ms,
            protocol_version,
            ..
        } => {
            assert_eq!(device_id, host.device.id);
            assert_eq!(heartbeat_ms, 15_000);
            assert_eq!(protocol_version, 1);
        }
        other => panic!("expected welcome, got {other:?}"),
    }
    // Snapshot taken while the controller was still offline.
    match next_signal(&mut host_socket).await {
        SignalServerToClient::Presence {
            device_id, online, ..
        } => {
            assert_eq!(device_id, controller.device.id);
            assert!(!online);
        }
        other => panic!("expected offline presence snapshot, got {other:?}"),
    }

    let mut controller_socket = connect(addr, &controller.device_token).await;
    send_signal(
        &mut controller_socket,
        &hello(controller.device.id, &controller.device_token),
    )
    .await;
    match next_signal(&mut controller_socket).await {
        SignalServerToClient::Welcome { device_id, .. } => {
            assert_eq!(device_id, controller.device.id)
        }
        other => panic!("expected welcome, got {other:?}"),
    }
    // Snapshot for the new socket and a presence broadcast for the old one.
    match next_signal(&mut controller_socket).await {
        SignalServerToClient::Presence {
            device_id, online, ..
        } => {
            assert_eq!(device_id, host.device.id);
            assert!(online);
        }
        other => panic!("expected presence snapshot, got {other:?}"),
    }
    match next_signal(&mut host_socket).await {
        SignalServerToClient::Presence {
            device_id, online, ..
        } => {
            assert_eq!(device_id, controller.device.id);
            assert!(online);
        }
        other => panic!("expected presence update, got {other:?}"),
    }

    // Heartbeat roundtrip.
    send_signal(
        &mut controller_socket,
        &SignalClientToServer::Ping {
            nonce: 42,
            sent_at_ms: 1,
        },
    )
    .await;
    match next_signal(&mut controller_socket).await {
        SignalServerToClient::Pong {
            nonce,
            sent_at_ms,
            server_time_ms,
        } => {
            assert_eq!(nonce, 42);
            assert_eq!(sent_at_ms, 1);
            assert!(server_time_ms > 0);
        }
        other => panic!("expected pong, got {other:?}"),
    }

    // REST creates the session; the host receives IncomingSession.
    let (status, body) =
        support::create_session(&api, &controller.device_token, &host.device, "control").await;
    assert_eq!(status, StatusCode::CREATED, "create failed: {body}");
    let session = support::session_from(body.clone());
    match next_signal(&mut host_socket).await {
        SignalServerToClient::IncomingSession { session: incoming } => {
            assert_eq!(incoming.id, session.id);
            assert_eq!(incoming.state, SessionState::Pending);
            assert_eq!(incoming.controller_name, "WS Controller");
        }
        other => panic!("expected incoming session, got {other:?}"),
    }

    // The controller cannot approve its own request; the error is non-fatal.
    send_signal(
        &mut controller_socket,
        &SignalClientToServer::Approve {
            session_id: session.id,
            pin: None,
        },
    )
    .await;
    match next_signal(&mut controller_socket).await {
        SignalServerToClient::Error { code, fatal, .. } => {
            assert_eq!(code, ErrorCode::SessionPermissionDenied);
            assert!(!fatal);
        }
        other => panic!("expected permission error, got {other:?}"),
    }

    // Host approves; both peers see the state transition.
    send_signal(
        &mut host_socket,
        &SignalClientToServer::Approve {
            session_id: session.id,
            pin: None,
        },
    )
    .await;
    for (label, socket) in [
        ("host", &mut host_socket),
        ("controller", &mut controller_socket),
    ] {
        match next_signal(socket).await {
            SignalServerToClient::SessionState {
                session_id,
                state,
                permissions,
            } => {
                assert_eq!(session_id, session.id, "{label}");
                assert_eq!(state, SessionState::Approved, "{label}");
                assert_eq!(
                    permissions,
                    er_proto::capability::SessionPermissions::control(),
                    "{label}"
                );
            }
            other => panic!("expected approved state for {label}, got {other:?}"),
        }
    }

    // The ticket is visible over REST and verifies with the shared secret.
    let (status, body) = support::call(
        &api,
        support::request(
            "GET",
            &format!("/api/v1/sessions/{}", session.id),
            Some(&pair.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["state"], "approved");
    let ticket = body["ticket"].as_str().expect("ticket").to_string();
    let decoded =
        er_server::verify_ticket(state.config.ticket_secret.as_bytes(), &ticket, now_ms())
            .expect("ticket verifies");
    assert_eq!(decoded.session_id, session.id);

    // Candidate exchange is forwarded live.
    let srflx = CandidateDto {
        kind: "srflx".into(),
        address: "203.0.113.7:5000".into(),
        priority: CandidateDto::priority_for("srflx"),
        protocol: "udp".into(),
        related: Some("192.168.0.2:5000".into()),
    };
    send_signal(
        &mut controller_socket,
        &SignalClientToServer::Candidates {
            session_id: session.id,
            generation: 1,
            candidates: vec![srflx.clone()],
        },
    )
    .await;
    match next_signal(&mut host_socket).await {
        SignalServerToClient::Candidates {
            session_id,
            generation,
            candidates,
        } => {
            assert_eq!(session_id, session.id);
            assert_eq!(generation, 1);
            assert_eq!(candidates, vec![srflx.clone()]);
        }
        other => panic!("expected forwarded candidates, got {other:?}"),
    }

    let host_candidate = CandidateDto {
        kind: "host".into(),
        address: "192.168.0.2:5100".into(),
        priority: CandidateDto::priority_for("host"),
        protocol: "udp".into(),
        related: None,
    };
    send_signal(
        &mut host_socket,
        &SignalClientToServer::Candidates {
            session_id: session.id,
            generation: 1,
            candidates: vec![host_candidate.clone()],
        },
    )
    .await;
    match next_signal(&mut controller_socket).await {
        SignalServerToClient::Candidates { candidates, .. } => {
            assert_eq!(candidates, vec![host_candidate]);
        }
        other => panic!("expected forwarded host candidates, got {other:?}"),
    }

    let (status, body) = support::call(
        &api,
        support::request(
            "GET",
            &format!("/api/v1/sessions/{}/candidates", session.id),
            Some(&pair.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["candidates"].as_array().unwrap().len(), 2);

    // Relay allocation is pushed to both peers over the signalling channel.
    let (status, body) = support::call(
        &api,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{}/relay", session.id),
            Some(&controller.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "relay allocation failed: {body}");
    let relay_endpoint = body["endpoint"].as_str().expect("endpoint").to_string();
    for (label, socket) in [
        ("host", &mut host_socket),
        ("controller", &mut controller_socket),
    ] {
        match next_signal(socket).await {
            SignalServerToClient::Relay { session_id, relay } => {
                assert_eq!(session_id, session.id, "{label}");
                assert_eq!(relay.endpoint, relay_endpoint, "{label}");
                assert!(!relay.token.is_empty(), "{label}");
            }
            other => panic!("expected relay allocation for {label}, got {other:?}"),
        }
    }

    // Either peer can end the session.
    send_signal(
        &mut controller_socket,
        &SignalClientToServer::End {
            session_id: session.id,
            reason: "done over ws".into(),
        },
    )
    .await;
    for (label, socket) in [
        ("host", &mut host_socket),
        ("controller", &mut controller_socket),
    ] {
        match next_signal(socket).await {
            SignalServerToClient::SessionState {
                session_id, state, ..
            } => {
                assert_eq!(session_id, session.id, "{label}");
                assert_eq!(state, SessionState::Ended, "{label}");
            }
            other => panic!("expected ended state for {label}, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn websocket_rejects_missing_token_and_mismatched_hello() {
    let state = support::state().await;
    let api = support::router(&state);
    let addr = start_server(&state).await;
    let pair = support::register_user(&api, "ws-auth@example.com").await;
    let device = support::register_device(
        &api,
        &pair.access_token,
        "WS Device",
        er_proto::capability::Platform::Linux,
    )
    .await;

    let request = format!("ws://{addr}/api/v1/ws")
        .into_client_request()
        .expect("request");
    match connect_async(request).await {
        Err(WsError::Http(response)) => {
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
        other => panic!("expected an HTTP 401, got {other:?}"),
    }

    let mut socket = connect(addr, &device.device_token).await;
    let wrong_device = DeviceId::generate();
    send_signal(&mut socket, &hello(wrong_device, &device.device_token)).await;
    match next_signal(&mut socket).await {
        SignalServerToClient::Error { code, fatal, .. } => {
            assert_eq!(code, ErrorCode::AuthTokenInvalid);
            assert!(fatal);
        }
        other => panic!("expected fatal auth error, got {other:?}"),
    }
}

#[tokio::test]
async fn browser_origin_upgrade_authenticates_from_hello_only() {
    // A browser cannot set the Authorization header on a WebSocket upgrade, so
    // the console must be able to authenticate with the Hello device token
    // alone. Only an allow-listed Origin may take this path.
    let state = support::state().await;
    let api = support::router(&state);
    let addr = start_server(&state).await;
    let pair = support::register_user(&api, "ws-browser@example.com").await;
    let host = support::register_device(
        &api,
        &pair.access_token,
        "Browser Host",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let controller = support::register_device(
        &api,
        &pair.access_token,
        "Browser Controller",
        er_proto::capability::Platform::Web,
    )
    .await;

    let mut request = format!("ws://{addr}/api/v1/ws")
        .into_client_request()
        .expect("request");
    request
        .headers_mut()
        .insert("origin", "http://127.0.0.1:5173".parse().unwrap());
    let (mut socket, response) = connect_async(request).await.expect("browser upgrade");
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);

    send_signal(
        &mut socket,
        &hello(controller.device.id, &controller.device_token),
    )
    .await;
    match next_signal(&mut socket).await {
        SignalServerToClient::Welcome { device_id, .. } => {
            assert_eq!(device_id, controller.device.id)
        }
        other => panic!("expected welcome after hello-only auth, got {other:?}"),
    }
    // Presence snapshot for the other device of the account.
    match next_signal(&mut socket).await {
        SignalServerToClient::Presence { device_id, .. } => {
            assert_eq!(device_id, host.device.id)
        }
        other => panic!("expected presence snapshot, got {other:?}"),
    }

    // The socket is fully functional: heartbeat roundtrip and session create.
    send_signal(
        &mut socket,
        &SignalClientToServer::Ping {
            nonce: 7,
            sent_at_ms: 99,
        },
    )
    .await;
    match next_signal(&mut socket).await {
        SignalServerToClient::Pong {
            nonce, sent_at_ms, ..
        } => {
            assert_eq!(nonce, 7);
            assert_eq!(sent_at_ms, 99);
        }
        other => panic!("expected pong, got {other:?}"),
    }

    let (status, body) =
        support::create_session(&api, &controller.device_token, &host.device, "control").await;
    assert_eq!(status, StatusCode::CREATED, "create failed: {body}");
    let session = support::session_from(body);
    assert_eq!(session.state, SessionState::Pending);
}

#[tokio::test]
async fn browser_upgrade_from_a_foreign_origin_is_rejected() {
    let state = support::state().await;
    let addr = start_server(&state).await;
    let mut request = format!("ws://{addr}/api/v1/ws")
        .into_client_request()
        .expect("request");
    request
        .headers_mut()
        .insert("origin", "http://evil.example".parse().unwrap());
    match connect_async(request).await {
        Err(WsError::Http(response)) => {
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
        }
        other => panic!("expected an HTTP 403, got {other:?}"),
    }
}

#[tokio::test]
async fn auto_approved_session_still_reaches_the_host() {
    // Regression: with require_approval = false the server approved the session
    // itself but never told the host, so the host stayed idle, published no
    // candidates and the controller timed out with ER-3001.
    let mut cfg = support::config();
    cfg.require_approval = false;
    let db = er_server::db::Db::for_test().await.expect("test database");
    let state = er_server::AppState::with_db(cfg, db).await.expect("state");
    let api = support::router(&state);
    let addr = start_server(&state).await;

    let pair = support::register_user(&api, "auto@example.com").await;
    let host = support::register_device(
        &api,
        &pair.access_token,
        "Auto Host",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let controller = support::register_device(
        &api,
        &pair.access_token,
        "Auto Controller",
        er_proto::capability::Platform::Windows,
    )
    .await;

    // P4-T1 之后自动放行只属于 unattended 策略。
    let (status, _) = support::call(
        &api,
        support::request(
            "PATCH",
            &format!("/api/v1/devices/{}/policy", host.device.id),
            Some(&pair.access_token),
            Some(serde_json::json!({ "policy": "unattended", "confirmed_at": er_server::util::now_ms() })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let mut host_socket = connect(addr, &host.device_token).await;
    send_signal(&mut host_socket, &hello(host.device.id, &host.device_token)).await;
    // Welcome plus the presence snapshot.
    let _ = next_signal(&mut host_socket).await;
    let _ = next_signal(&mut host_socket).await;

    let (status, body) =
        support::create_session(&api, &controller.device_token, &host.device, "control").await;
    assert_eq!(status, StatusCode::CREATED, "create failed: {body}");
    let session = support::session_from(body);
    assert_eq!(
        session.state,
        SessionState::Approved,
        "auto-approval must approve immediately"
    );

    // The host must still be told, otherwise nothing starts.
    let mut seen_incoming = false;
    for _ in 0..6 {
        match next_signal(&mut host_socket).await {
            SignalServerToClient::IncomingSession { session: got } => {
                assert_eq!(got.id, session.id);
                assert_eq!(got.state, SessionState::Approved);
                // Auto-approval mints the ticket at creation, so it is already
                // present here; the host may use it directly.
                assert!(
                    got.ticket.is_some(),
                    "an auto-approved session must carry its ticket"
                );
                seen_incoming = true;
                break;
            }
            // Session state broadcasts are expected alongside the notification.
            SignalServerToClient::SessionState { .. } => continue,
            _ => continue,
        }
    }
    assert!(
        seen_incoming,
        "the host never received IncomingSession for an auto-approved session"
    );
}

#[tokio::test]
async fn revoking_a_connected_device_kicks_the_socket() {
    let state = support::state().await;
    let api = support::router(&state);
    let addr = start_server(&state).await;
    let pair = support::register_user(&api, "kick@example.com").await;
    let device = support::register_device(
        &api,
        &pair.access_token,
        "Kickable",
        er_proto::capability::Platform::Macos,
    )
    .await;

    let mut ws = connect(addr, &device.device_token).await;
    send_signal(&mut ws, &hello(device.device.id, &device.device_token)).await;
    loop {
        if matches!(
            next_signal(&mut ws).await,
            SignalServerToClient::Welcome { .. }
        ) {
            break;
        }
    }

    let (status, _) = support::call(
        &api,
        support::request(
            "POST",
            &format!("/api/v1/devices/{}/revoke", device.device.id),
            Some(&pair.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // 撤销联动：socket 收到 Kicked，而不是等心跳超时。
    let mut kicked = false;
    for _ in 0..10 {
        if let SignalServerToClient::Kicked { reason } = next_signal(&mut ws).await {
            assert!(reason.contains("revoked"), "reason: {reason}");
            kicked = true;
            break;
        }
    }
    assert!(kicked, "the revoked device must be kicked immediately");

    // 同时标记了「待移出网络」，供 P5 消费。
    let pending = state
        .redis
        .smembers(&er_server::redis_keys::network_pending_removal())
        .await
        .expect("pending set");
    assert!(
        pending.contains(&device.device.id.to_string()),
        "pending: {pending:?}"
    );
}
