//! End-to-end proof of the control-plane client against a real er-server:
//! REST authentication, device and session lifecycle, candidate exchange, the
//! relay failure path and the WebSocket signalling channel.
//!
//! Every test binds a real TCP listener on 127.0.0.1:0, serves the production
//! router and talks to it with reqwest and tokio-tungstenite; nothing is mocked.

use er_agent::control::{ControlClient, SignalClient};
use er_core::error::ErrorCode;
use er_core::ids::{DeviceId, Id128};
use er_proto::api::{
    CandidateDto, DeviceRegisterResponse, DeviceUpdateRequest, SessionCreateRequest, SessionMode,
    SessionState, TokenPair,
};
use er_proto::capability::{Capabilities, Platform};
use er_proto::control::{SignalClientToServer, SignalServerToClient};
use er_server::{app, AppState, ServerConfig};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;

const PASSWORD: &str = "correct horse battery";
const HEARTBEAT_MS: u64 = 1_000;
const SIGNAL_TIMEOUT: Duration = Duration::from_secs(5);

struct TestServer {
    http: String,
    ws: String,
    addr: SocketAddr,
    state: AppState,
    _task: tokio::task::JoinHandle<()>,
}

async fn start_server() -> TestServer {
    let config = ServerConfig {
        bind: "127.0.0.1:0".into(),
        jwt_secret: "er-agent-e2e-jwt-secret-0123456789".into(),
        ticket_secret: "er-agent-e2e-ticket-secret-0123456789".into(),
        redis_url: std::env::var("ER_TEST_REDIS_URL")
            .unwrap_or_else(|_| "redis://127.0.0.1:56379".to_string()),
        relay_bind: "127.0.0.1:0".into(),
        relay_enabled: false,
        session_ttl: 600,
        ticket_ttl: 60,
        access_token_ttl: 900,
        refresh_token_ttl: 3_600,
        pairing_ttl: 300,
        require_approval: true,
        captcha_required: false,
        captcha_rate_limit: 10_000,
        login_rate_limit: 10_000,
        login_rate_window_secs: 60,
        relay_allocation_ttl: 60,
        relay_max_kbps: 8_000,
        heartbeat_ms: HEARTBEAT_MS,
        log_level: "warn".into(),
        log_json: false,
        ..ServerConfig::default()
    };
    let db = er_server::db::Db::for_test().await.expect("test database");
    let state = AppState::with_db(config, db).await.expect("server state");
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind control-plane listener");
    let addr = listener.local_addr().expect("listener address");
    let router = app(state.clone());
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    TestServer {
        http: format!("http://{addr}"),
        ws: format!("ws://{addr}/api/v1/ws"),
        addr,
        state,
        _task: task,
    }
}

/// TCP proxy that can cut every live connection, used to prove the signalling
/// client reconnects on its own rather than only when the caller redials.
struct CutProxy {
    addr: SocketAddr,
    cut: broadcast::Sender<()>,
    _task: tokio::task::JoinHandle<()>,
}

impl CutProxy {
    fn cut(&self) {
        let _ = self.cut.send(());
    }
}

async fn start_cut_proxy(upstream: SocketAddr) -> CutProxy {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind cut proxy");
    let addr = listener.local_addr().expect("proxy address");
    let (cut, _) = broadcast::channel(8);
    let notify = cut.clone();
    let task = tokio::spawn(async move {
        loop {
            let (mut downstream, _) = match listener.accept().await {
                Ok(pair) => pair,
                Err(_) => break,
            };
            let mut cut_rx = notify.subscribe();
            tokio::spawn(async move {
                let mut upstream = match TcpStream::connect(upstream).await {
                    Ok(stream) => stream,
                    Err(_) => return,
                };
                tokio::select! {
                    _ = tokio::io::copy_bidirectional(&mut downstream, &mut upstream) => {}
                    _ = cut_rx.recv() => {}
                }
            });
        }
    });
    CutProxy {
        addr,
        cut,
        _task: task,
    }
}

/// 32 random bytes encoded as unpadded base64url, the format the server expects.
fn public_key() -> String {
    let mut bytes = Vec::with_capacity(32);
    bytes.extend_from_slice(Id128::generate().as_bytes());
    bytes.extend_from_slice(Id128::generate().as_bytes());
    er_server::util::b64url_encode(&bytes)
}

async fn new_user(server: &TestServer, email: &str) -> (ControlClient, TokenPair) {
    let mut client = ControlClient::new(&server.http).expect("client");
    let pair = client
        .register(email, PASSWORD, "E2E User")
        .await
        .expect("register");
    (client, pair)
}

/// A second client for the same account; it has no refresh token so it can
/// never race the primary client on rotation.
fn secondary_client(server: &TestServer, pair: &TokenPair) -> ControlClient {
    let mut client = ControlClient::new(&server.http).expect("client");
    client.set_access_token(&pair.access_token);
    client
}

async fn register_device(
    client: &mut ControlClient,
    name: &str,
    platform: Platform,
) -> DeviceRegisterResponse {
    client
        .register_device(name, Capabilities::baseline(platform), &public_key())
        .await
        .expect("register device")
}

fn session_request(target: DeviceId, mode: SessionMode) -> SessionCreateRequest {
    SessionCreateRequest {
        target_device_id: target,
        permissions: None,
        mode,
        reason: Some("er-agent e2e".to_string()),
    }
}

fn candidate(kind: &str, address: &str) -> CandidateDto {
    CandidateDto {
        kind: kind.to_string(),
        address: address.to_string(),
        priority: CandidateDto::priority_for(kind),
        protocol: "udp".to_string(),
        related: None,
    }
}

async fn wait_for_signal(
    client: &mut SignalClient,
    predicate: impl Fn(&SignalServerToClient) -> bool,
) -> SignalServerToClient {
    wait_for_signal_within(client, SIGNAL_TIMEOUT, predicate).await
}

async fn wait_for_signal_within(
    client: &mut SignalClient,
    timeout: Duration,
    predicate: impl Fn(&SignalServerToClient) -> bool,
) -> SignalServerToClient {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for the expected signal"
        );
        match tokio::time::timeout(remaining, client.recv()).await {
            Ok(Some(signal)) => {
                if predicate(&signal) {
                    return signal;
                }
            }
            Ok(None) => panic!("signalling stream closed"),
            Err(_) => panic!("timed out waiting for the expected signal"),
        }
    }
}

async fn wait_for_rtt(client: &mut SignalClient) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while client.rtt_us() == 0 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(client.rtt_us() > 0, "RTT was never measured");
}

#[tokio::test]
async fn rest_register_login_me_and_invalid_tokens() {
    let server = start_server().await;
    let mut client = ControlClient::new(&server.http).expect("client");
    let pair = client
        .register("ada@example.com", PASSWORD, "Ada")
        .await
        .expect("register");
    assert_eq!(pair.user.email, "ada@example.com");
    assert_eq!(pair.expires_in, 900);
    assert!(pair.access_token.starts_with("eyJ"));
    assert!(pair.refresh_token.starts_with("rt_"));
    assert!(client.access_token().is_some());
    assert!(client.refresh_token().is_some());

    let me = client.me().await.expect("me");
    assert_eq!(me.id, pair.user.id);
    assert_eq!(me.display_name, "Ada");

    let login = client
        .login("ada@example.com", PASSWORD)
        .await
        .expect("login");
    assert_ne!(login.access_token, pair.access_token);
    assert_eq!(login.user.email, "ada@example.com");
    assert_eq!(
        client.me().await.expect("me after login").email,
        "ada@example.com"
    );

    let error = client
        .login("ada@example.com", "wrong password")
        .await
        .expect_err("wrong password must fail");
    assert_eq!(error.code, ErrorCode::AuthInvalidCredentials);

    let mut anonymous = ControlClient::new(&server.http).expect("client");
    let error = anonymous.me().await.expect_err("missing token");
    assert_eq!(error.code, ErrorCode::AuthTokenInvalid);

    let mut forged = ControlClient::new(&server.http).expect("client");
    forged.set_access_token("garbage-token");
    let error = forged.me().await.expect_err("forged token");
    assert_eq!(error.code, ErrorCode::AuthTokenInvalid);
    assert_eq!(error.code.number(), 1003);
}

#[tokio::test]
async fn device_registration_listing_patch_and_delete() {
    let server = start_server().await;
    let (mut user, pair) = new_user(&server, "devices@example.com").await;
    let mut host = secondary_client(&server, &pair);
    let host_device = register_device(&mut host, "Mac Studio", Platform::Macos).await;
    assert!(host_device.device_token.starts_with("erd_"));
    assert_eq!(
        host.device_token(),
        Some(host_device.device_token.as_str()),
        "register_device must remember the device token"
    );
    assert!(!host_device.device.trusted);
    assert_eq!(host_device.device.fingerprint.len(), 16);
    assert_eq!(host_device.device.platform, Platform::Macos);

    let controller_device = register_device(&mut user, "Web Console", Platform::Web).await;
    assert_eq!(
        user.device_token(),
        Some(controller_device.device_token.as_str())
    );

    let devices = user.list_devices().await.expect("list devices").items;
    assert_eq!(devices.len(), 2);
    let ids: Vec<DeviceId> = devices.iter().map(|device| device.id).collect();
    assert!(ids.contains(&host_device.device.id));
    assert!(ids.contains(&controller_device.device.id));

    let updated = user
        .patch_device(
            host_device.device.id,
            DeviceUpdateRequest {
                name: Some("Studio Renamed".to_string()),
                trusted: Some(true),
            },
        )
        .await
        .expect("patch device");
    assert_eq!(updated.name, "Studio Renamed");
    assert!(updated.trusted);

    user.delete_device(controller_device.device.id)
        .await
        .expect("delete device");
    let devices = user.list_devices().await.expect("list after delete").items;
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].id, host_device.device.id);

    let error = user
        .delete_device(controller_device.device.id)
        .await
        .expect_err("deleting twice must fail");
    assert_eq!(error.code, ErrorCode::DeviceNotFound);
}

#[tokio::test]
async fn session_create_approve_candidates_relay_and_end() {
    let server = start_server().await;
    let (mut controller, pair) = new_user(&server, "sessions@example.com").await;
    let mut host = secondary_client(&server, &pair);
    let host_device = register_device(&mut host, "Mac Host", Platform::Macos).await;
    let controller_device = register_device(&mut controller, "Browser", Platform::Web).await;

    let request = session_request(host_device.device.id, SessionMode::Control);
    let mut access_only = secondary_client(&server, &pair);
    let error = access_only
        .create_session(request.clone())
        .await
        .expect_err("session creation needs a device token");
    assert_eq!(error.code, ErrorCode::AuthForbidden);

    let session = controller
        .create_session(request)
        .await
        .expect("create session");
    assert_eq!(session.state, SessionState::Pending);
    assert_eq!(session.host_device_id, host_device.device.id);
    assert_eq!(session.controller_device_id, controller_device.device.id);
    assert_eq!(session.controller_name, "Browser");
    assert!(session.ticket.is_none());

    let fetched = controller
        .get_session(session.id)
        .await
        .expect("get session");
    assert_eq!(fetched.id, session.id);
    assert_eq!(fetched.state, SessionState::Pending);

    let approved = host
        .approve_session(session.id, None)
        .await
        .expect("host approval with pin=None");
    assert_eq!(approved.state, SessionState::Approved);
    assert!(approved.ticket.is_some());

    // 重复批准是幂等的（P4-T9）：返回当前状态而不是报错。
    let again = host
        .approve_session(session.id, None)
        .await
        .expect("double approval must be idempotent");
    assert_eq!(again.state, SessionState::Approved);

    let host_list = host
        .submit_candidates(session.id, vec![candidate("host", "192.168.0.5:5000")])
        .await
        .expect("host candidates");
    assert_eq!(host_list.candidates.len(), 1);
    let merged = controller
        .submit_candidates(
            session.id,
            vec![
                candidate("srflx", "203.0.113.9:6000"),
                candidate("relay", "127.0.0.1:3479"),
            ],
        )
        .await
        .expect("controller candidates");
    assert_eq!(merged.candidates.len(), 3);
    assert_eq!(merged.candidates[0].kind, "host");
    let listed = controller
        .list_candidates(session.id)
        .await
        .expect("list candidates");
    assert_eq!(listed.candidates.len(), 3);
    assert_eq!(listed.generation, merged.generation);

    let error = host
        .allocate_relay(session.id)
        .await
        .expect_err("relay is disabled on this server");
    assert_eq!(error.code, ErrorCode::NetRelayUnavailable);
    assert_eq!(error.code.number(), 3004);

    let ended = controller
        .end_session(session.id, Some("test finished".to_string()))
        .await
        .expect("end session");
    assert_eq!(ended.state, SessionState::Ended);
    let ended_again = host
        .end_session(session.id, None)
        .await
        .expect("ending again is idempotent");
    assert_eq!(ended_again.state, SessionState::Ended);
}

#[tokio::test]
async fn host_deny_and_wrong_device_is_forbidden() {
    let server = start_server().await;
    let (mut controller, pair) = new_user(&server, "deny@example.com").await;
    let mut host = secondary_client(&server, &pair);
    let host_device = register_device(&mut host, "Deny Host", Platform::Macos).await;
    let _controller_device = register_device(&mut controller, "Deny Browser", Platform::Web).await;

    let session = controller
        .create_session(session_request(host_device.device.id, SessionMode::View))
        .await
        .expect("create session");

    let error = controller
        .approve_session(session.id, None)
        .await
        .expect_err("the controller may not approve");
    assert_eq!(error.code, ErrorCode::SessionPermissionDenied);

    let error = controller
        .deny_session(session.id, "not mine")
        .await
        .expect_err("the controller may not deny");
    assert_eq!(error.code, ErrorCode::SessionPermissionDenied);

    let denied = host
        .deny_session(session.id, "not now")
        .await
        .expect("host deny");
    assert_eq!(denied.state, SessionState::Rejected);
    assert!(denied.ticket.is_none());

    let error = host
        .approve_session(session.id, None)
        .await
        .expect_err("a rejected session cannot be approved");
    assert_eq!(error.code, ErrorCode::SessionAlreadyActive);

    let ended = controller
        .end_session(session.id, Some("cleanup".to_string()))
        .await
        .expect("ending a rejected session is idempotent");
    assert_eq!(ended.state, SessionState::Rejected);
}

#[tokio::test]
async fn access_token_is_refreshed_once_on_401() {
    let server = start_server().await;
    let (mut client, pair) = new_user(&server, "refresh@example.com").await;
    let original_refresh = pair.refresh_token.clone();
    let original_access = pair.access_token.clone();

    client.set_access_token("definitely-not-a-jwt");
    let me = client.me().await.expect("auto refresh and replay");
    assert_eq!(me.email, "refresh@example.com");
    assert_ne!(client.refresh_token(), Some(original_refresh.as_str()));
    assert_ne!(client.access_token(), Some(original_access.as_str()));
    assert!(client.me().await.is_ok(), "the replayed token stays valid");
}

#[tokio::test]
async fn refresh_reuse_fails_fast_with_er_1004() {
    let server = start_server().await;
    let (mut client, pair) = new_user(&server, "refresh-fail@example.com").await;
    let first_refresh = pair.refresh_token.clone();
    let rotated = client.refresh().await.expect("first refresh");
    assert_eq!(client.refresh_token(), Some(rotated.refresh_token.as_str()));

    client.set_refresh_token(first_refresh);
    let error = client
        .refresh()
        .await
        .expect_err("a replayed refresh token must fail");
    assert_eq!(error.code, ErrorCode::AuthRefreshReuse);
    assert_eq!(error.code.number(), 1004);

    client.set_access_token("stale");
    let started = std::time::Instant::now();
    let error = client
        .me()
        .await
        .expect_err("refresh reuse must surface instead of looping");
    assert_eq!(error.code, ErrorCode::AuthRefreshReuse);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "a failed refresh must not retry forever"
    );

    let mut malformed = ControlClient::new(&server.http).expect("client");
    malformed.set_refresh_token("rt_not_a_valid_token");
    let error = malformed.refresh().await.expect_err("malformed token");
    assert_eq!(error.code, ErrorCode::AuthTokenInvalid);
}

#[tokio::test]
async fn expired_refresh_token_maps_to_er_1002() {
    let server = start_server().await;
    let (mut client, _pair) = new_user(&server, "expired@example.com").await;
    sqlx::query("UPDATE refresh_tokens SET expires_at = 1")
        .execute(server.state.db.pool())
        .await
        .expect("rewrite refresh expiry");
    let error = client.refresh().await.expect_err("expired refresh token");
    assert_eq!(error.code, ErrorCode::AuthTokenExpired);
    assert_eq!(error.code.number(), 1002);
}

#[tokio::test]
async fn candidate_exchange_deduplicates_and_orders() {
    let server = start_server().await;
    let (mut controller, pair) = new_user(&server, "candidates@example.com").await;
    let mut host = secondary_client(&server, &pair);
    let host_device = register_device(&mut host, "Candidate Host", Platform::Macos).await;
    let _controller_device =
        register_device(&mut controller, "Candidate Browser", Platform::Web).await;
    let session = controller
        .create_session(session_request(host_device.device.id, SessionMode::Control))
        .await
        .expect("create session");
    host.approve_session(session.id, None)
        .await
        .expect("approve session");

    let first = host
        .submit_candidates(
            session.id,
            vec![
                candidate("host", "192.168.0.5:5000"),
                candidate("host", "192.168.0.5:5000"),
            ],
        )
        .await
        .expect("duplicate candidates");
    assert_eq!(first.candidates.len(), 1);
    assert_eq!(first.generation, 1);

    let second = host
        .submit_candidates(session.id, vec![candidate("host", "192.168.0.6:5001")])
        .await
        .expect("second generation");
    assert_eq!(second.generation, 2);
    assert_eq!(second.candidates.len(), 2);

    let merged = controller
        .submit_candidates(
            session.id,
            vec![
                candidate("relay", "127.0.0.1:3479"),
                candidate("srflx", "203.0.113.9:6000"),
            ],
        )
        .await
        .expect("controller candidates");
    assert_eq!(merged.generation, 2);
    let kinds: Vec<&str> = merged
        .candidates
        .iter()
        .map(|candidate| candidate.kind.as_str())
        .collect();
    assert_eq!(kinds, vec!["host", "host", "srflx", "relay"]);

    let error = host
        .submit_candidates(session.id, Vec::new())
        .await
        .expect_err("an empty candidate list is rejected");
    assert_eq!(error.code, ErrorCode::RequestInvalid);
}

#[tokio::test]
async fn websocket_welcome_pong_and_incoming_session() {
    let server = start_server().await;
    let (mut controller, pair) = new_user(&server, "ws@example.com").await;
    let mut host = secondary_client(&server, &pair);
    let host_device = register_device(&mut host, "WS Host", Platform::Macos).await;
    let _controller_device = register_device(&mut controller, "WS Browser", Platform::Web).await;

    let mut signal =
        SignalClient::connect(&server.ws, host_device.device.id, &host_device.device_token)
            .await
            .expect("websocket connect");

    let welcome = wait_for_signal(&mut signal, |signal| {
        matches!(signal, SignalServerToClient::Welcome { .. })
    })
    .await;
    match welcome {
        SignalServerToClient::Welcome {
            device_id,
            heartbeat_ms,
            protocol_version,
            ..
        } => {
            assert_eq!(device_id, host_device.device.id);
            assert_eq!(heartbeat_ms, HEARTBEAT_MS);
            assert_eq!(protocol_version, 1);
        }
        other => panic!("expected welcome, got {other:?}"),
    }
    assert_eq!(signal.heartbeat_ms(), HEARTBEAT_MS);

    signal
        .send(SignalClientToServer::Ping {
            nonce: 42,
            sent_at_ms: 1,
        })
        .await
        .expect("send ping");
    let pong = wait_for_signal(&mut signal, |signal| {
        matches!(signal, SignalServerToClient::Pong { nonce: 42, .. })
    })
    .await;
    match pong {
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
    wait_for_rtt(&mut signal).await;

    let session = controller
        .create_session(session_request(host_device.device.id, SessionMode::Control))
        .await
        .expect("create session");
    let incoming = wait_for_signal(&mut signal, |signal| {
        matches!(signal, SignalServerToClient::IncomingSession { .. })
    })
    .await;
    match incoming {
        SignalServerToClient::IncomingSession { session: received } => {
            assert_eq!(received.id, session.id);
            assert_eq!(received.state, SessionState::Pending);
            assert_eq!(received.controller_name, "WS Browser");
        }
        other => panic!("expected incoming session, got {other:?}"),
    }
}

#[tokio::test]
async fn websocket_disconnect_then_reconnect_still_works() {
    let server = start_server().await;
    let (mut user, _pair) = new_user(&server, "ws-reconnect@example.com").await;
    let device = register_device(&mut user, "Reconnect Host", Platform::Macos).await;

    {
        let mut first = SignalClient::connect(&server.ws, device.device.id, &device.device_token)
            .await
            .expect("first connection");
        wait_for_signal(&mut first, |signal| {
            matches!(signal, SignalServerToClient::Welcome { .. })
        })
        .await;
        first
            .send(SignalClientToServer::Ping {
                nonce: 1,
                sent_at_ms: 1,
            })
            .await
            .expect("ping on first connection");
        wait_for_signal(&mut first, |signal| {
            matches!(signal, SignalServerToClient::Pong { nonce: 1, .. })
        })
        .await;
    }

    let mut second = SignalClient::connect(&server.ws, device.device.id, &device.device_token)
        .await
        .expect("reconnect");
    let welcome = wait_for_signal(&mut second, |signal| {
        matches!(signal, SignalServerToClient::Welcome { .. })
    })
    .await;
    match welcome {
        SignalServerToClient::Welcome { device_id, .. } => {
            assert_eq!(device_id, device.device.id)
        }
        other => panic!("expected welcome after reconnect, got {other:?}"),
    }
    second
        .send(SignalClientToServer::Ping {
            nonce: 2,
            sent_at_ms: 2,
        })
        .await
        .expect("ping after reconnect");
    let pong = wait_for_signal(&mut second, |signal| {
        matches!(signal, SignalServerToClient::Pong { nonce: 2, .. })
    })
    .await;
    assert!(matches!(pong, SignalServerToClient::Pong { nonce: 2, .. }));
    wait_for_rtt(&mut second).await;
}

#[tokio::test]
async fn websocket_client_reconnects_after_the_transport_is_cut() {
    let server = start_server().await;
    let (mut user, _pair) = new_user(&server, "ws-auto-reconnect@example.com").await;
    let device = register_device(&mut user, "Auto Reconnect Host", Platform::Macos).await;
    let proxy = start_cut_proxy(server.addr).await;
    let ws_url = format!("ws://{}/api/v1/ws", proxy.addr);
    let mut signal = SignalClient::connect(&ws_url, device.device.id, &device.device_token)
        .await
        .expect("connect through the cut proxy");
    wait_for_signal(&mut signal, |signal| {
        matches!(signal, SignalServerToClient::Welcome { .. })
    })
    .await;

    proxy.cut();

    let welcome = wait_for_signal_within(&mut signal, Duration::from_secs(10), |signal| {
        matches!(signal, SignalServerToClient::Welcome { .. })
    })
    .await;
    match welcome {
        SignalServerToClient::Welcome { device_id, .. } => assert_eq!(device_id, device.device.id),
        other => panic!("expected welcome after an automatic reconnect, got {other:?}"),
    }
    signal
        .send(SignalClientToServer::Ping {
            nonce: 7,
            sent_at_ms: 7,
        })
        .await
        .expect("ping after the automatic reconnect");
    let pong = wait_for_signal(&mut signal, |signal| {
        matches!(signal, SignalServerToClient::Pong { nonce: 7, .. })
    })
    .await;
    assert!(matches!(pong, SignalServerToClient::Pong { nonce: 7, .. }));
    wait_for_rtt(&mut signal).await;
}

#[tokio::test]
async fn websocket_rejects_bad_tokens() {
    let server = start_server().await;
    let (mut user, _pair) = new_user(&server, "ws-bad@example.com").await;
    let device = register_device(&mut user, "Bad Token Host", Platform::Macos).await;

    let error = match SignalClient::connect(&server.ws, device.device.id, "erd_invalid_token").await
    {
        Ok(_) => panic!("an unknown device token must not connect"),
        Err(error) => error,
    };
    assert_eq!(error.code, ErrorCode::AuthTokenInvalid);

    let error =
        match SignalClient::connect(&server.ws, DeviceId::generate(), &device.device_token).await {
            Ok(_) => panic!("a mismatched device id must not connect"),
            Err(error) => error,
        };
    assert_eq!(error.code, ErrorCode::AuthTokenInvalid);

    let error = match SignalClient::connect(&server.ws, device.device.id, "boundary-value").await {
        Ok(_) => panic!("a non-bearer token must not connect"),
        Err(error) => error,
    };
    assert_eq!(error.code, ErrorCode::AuthTokenInvalid);
}

#[tokio::test]
async fn runtime_config_version_and_health_are_public() {
    let server = start_server().await;
    let mut client = ControlClient::new(&server.http).expect("client");

    let config = client.runtime_config().await.expect("runtime config");
    assert_eq!(config.protocol_version, 1);
    assert!(config.require_approval);
    assert!(!config.relay_enabled);
    assert_eq!(config.heartbeat_ms, HEARTBEAT_MS);
    assert_eq!(config.session_ticket_ttl_secs, 60);

    let version = client.version().await.expect("version");
    assert_eq!(version.protocol_version, 1);
    assert!(!version.latest_version.is_empty());
    assert!(!version.min_supported_version.is_empty());

    let health = client.health().await.expect("health");
    assert_eq!(health.status, "ok");
    assert_eq!(health.database, "ok");
}
