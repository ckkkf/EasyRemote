//! Real two-sided end-to-end test: er-server + er-hostd runtime + er-control runtime.
//!
//! Nothing about the transport is mocked. The test starts the production axum
//! router on a loopback TCP listener, registers two devices through the real
//! REST API, opens the real signalling WebSocket, creates and approves a
//! session, exchanges candidates, and establishes a Noise-secured UDP session
//! on 127.0.0.1. Video is encoded and decoded by real ffmpeg child processes;
//! files are written to a real directory and verified by the protocol's
//! SHA-256 handshake.
//!
//! Two deliberate boundaries, both documented:
//! * capture uses the synthetic frame source because an automated test has no
//!   screen-recording permission on this host; encoding and decoding stay real;
//! * input injection uses a recording EventPoster instead of the macOS
//!   CoreGraphics backend so the test cannot move the user's pointer; the
//!   protocol path, rate limiting and key bookkeeping are the production ones.

use er_agent::control::{ControlClient, SignalClient};
use er_agent::session::{establish_controller, establish_host, Role, SessionConfig};
use er_clipboard::{ClipboardSync, MemoryBackend, SyncConfig};
use er_core::ids::{Id128, SessionId};
use er_crypto::identity::{encode_public_key, DeviceIdentity};
use er_daemon::duplex::{
    single_display_layout, CaptureSourceKind, ControllerRuntime, ControllerRuntimeConfig,
    HostRuntime, HostRuntimeConfig,
};
use er_input::{EventPoster, InputSession, PlatformEvent, RateLimitPolicy};
use er_media::capture::CaptureConfig;
use er_media::decode::DecoderConfig;
use er_media::encode::EncoderConfig;
use er_net::path::PathKind;
use er_proto::api::{
    CandidateDto, DeviceRegisterResponse, SessionCreateRequest, SessionMode, SessionState,
    TokenPair,
};
use er_proto::capability::{Capabilities, Platform, SessionPermissions};
use er_proto::control::SignalServerToClient;
use er_proto::input::{InputEvent, KeyCode};
use er_proto::peer::PeerMessage;
use er_server::relay::RelayService;
use er_server::{app, AppState, ServerConfig};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::oneshot;

const PASSWORD: &str = "correct horse battery";
const HEARTBEAT_MS: u64 = 1_000;

/// Failures of this test are almost always liveness problems on one of the two
/// runtimes, so a failing run prints the real timeline:
/// `RUST_LOG=debug cargo test -p er-daemon --test e2e_duplex -- --nocapture`.
fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_test_writer()
        .try_init();
}

struct TestServer {
    http: String,
    ws: String,
    /// Present only when the relay was enabled for this test; the same service
    /// that forwards the datagrams is kept here so tests can read its counters.
    relay: Option<Arc<RelayService>>,
    _cleanup: Option<tokio::task::JoinHandle<()>>,
    _task: tokio::task::JoinHandle<()>,
}

async fn start_server() -> TestServer {
    start_server_with_relay(false).await
}

/// Start the production router, optionally with the real UDP relay bound to a
/// loopback port. The relay receive loop is spawned exactly as `main` does.
async fn start_server_with_relay(relay_enabled: bool) -> TestServer {
    let config = ServerConfig {
        bind: "127.0.0.1:0".into(),
        jwt_secret: "er-daemon-duplex-jwt-secret-0123456789".into(),
        ticket_secret: "er-daemon-duplex-ticket-secret-0123456789".into(),
        redis_url: std::env::var("ER_TEST_REDIS_URL")
            .unwrap_or_else(|_| "redis://127.0.0.1:56379".to_string()),
        relay_bind: "127.0.0.1:0".into(),
        relay_enabled,
        session_ttl: 600,
        ticket_ttl: 120,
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
    let relay = state.relay.clone();
    let cleanup = if let Some(relay) = &relay {
        tokio::spawn(Arc::clone(relay).run());
        Some(relay.spawn_cleanup())
    } else {
        None
    };
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind listener");
    let addr = listener.local_addr().expect("listener address");
    let router = app(state);
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    TestServer {
        http: format!("http://{addr}"),
        ws: format!("ws://{addr}/api/v1/ws"),
        relay,
        _cleanup: cleanup,
        _task: task,
    }
}

/// Poster that records events instead of touching the desktop.
struct RecordingPoster {
    events: Arc<Mutex<Vec<PlatformEvent>>>,
}

impl EventPoster for RecordingPoster {
    fn post(&mut self, event: PlatformEvent) -> er_core::error::Result<()> {
        self.events.lock().unwrap().push(event);
        Ok(())
    }
    fn release_modifiers(&mut self) -> er_core::error::Result<()> {
        Ok(())
    }
    fn backend_name(&self) -> &'static str {
        "recording"
    }
}

/// Read signalling messages until the host is asked to approve a session.
async fn wait_for_incoming_session(client: &mut SignalClient) -> er_proto::api::SessionDto {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for IncomingSession"
        );
        match tokio::time::timeout(remaining, client.recv()).await {
            Ok(Some(SignalServerToClient::IncomingSession { session })) => return session,
            Ok(Some(_)) => continue,
            Ok(None) => panic!("signalling channel closed while waiting for IncomingSession"),
            Err(_) => panic!("timed out waiting for IncomingSession"),
        }
    }
}

fn full_permissions() -> SessionPermissions {
    SessionPermissions {
        video: true,
        audio: false,
        input: true,
        clipboard: true,
        files: true,
        files_write: true,
    }
}

fn deterministic_bytes(len: usize, seed: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    let mut state = seed;
    for _ in 0..len {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        out.push((state >> 33) as u8);
    }
    out
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "er-duplex-{tag}-{}-{}",
        std::process::id(),
        Id128::generate().encode()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

async fn wait_clipboard_applied<B: er_clipboard::ClipboardBackend>(
    session: &er_daemon::duplex::ControllerSession<B>,
    wanted: u64,
) -> er_daemon::duplex::ControllerStats {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let stats = session.stats();
        if stats.clipboard_applied >= wanted {
            return stats;
        }
        assert!(
            Instant::now() < deadline,
            "clipboard never reached the controller: {stats:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn real_server_drives_a_duplex_session() {
    init_tracing();
    let server = start_server().await;
    let email = format!("duplex-{}@example.com", Id128::generate().encode());

    // --- accounts and devices through the real REST API ---------------------
    let mut owner = ControlClient::new(&server.http).expect("control client");
    let pair: TokenPair = owner
        .register(&email, PASSWORD, "Duplex Owner")
        .await
        .expect("register");

    let host_identity = DeviceIdentity::generate();
    let controller_identity = DeviceIdentity::generate();

    let mut host_admin = ControlClient::new(&server.http).expect("host admin");
    host_admin.set_access_token(pair.access_token.clone());
    let host_device: DeviceRegisterResponse = host_admin
        .register_device(
            "duplex-host",
            Capabilities::baseline(Platform::Macos),
            &encode_public_key(&host_identity.public_key()),
        )
        .await
        .expect("register host");

    let mut controller_admin = ControlClient::new(&server.http).expect("controller admin");
    controller_admin.set_access_token(pair.access_token.clone());
    let controller_device: DeviceRegisterResponse = controller_admin
        .register_device(
            "duplex-controller",
            Capabilities::baseline(Platform::Macos),
            &encode_public_key(&controller_identity.public_key()),
        )
        .await
        .expect("register controller");

    // --- signalling socket for the host ------------------------------------
    let mut host_signal =
        SignalClient::connect(&server.ws, host_device.device.id, &host_device.device_token)
            .await
            .expect("host signalling");

    // --- controller creates the session ------------------------------------
    let mut controller = ControlClient::new(&server.http).expect("controller");
    controller.set_access_token(pair.access_token.clone());
    controller.set_device_token(controller_device.device_token.clone());
    let created = controller
        .create_session(SessionCreateRequest {
            target_device_id: host_device.device.id,
            permissions: Some(full_permissions()),
            mode: SessionMode::Control,
            reason: Some("duplex e2e".to_string()),
        })
        .await
        .expect("create session");
    assert_eq!(created.state, SessionState::Pending);
    let session_id: SessionId = created.id;

    let incoming = wait_for_incoming_session(&mut host_signal).await;
    assert_eq!(incoming.id, session_id);

    // --- host approves through REST ----------------------------------------
    let mut host_device_client = ControlClient::new(&server.http).expect("host device client");
    host_device_client.set_device_token(host_device.device_token.clone());
    let approved = host_device_client
        .approve_session(session_id, None)
        .await
        .expect("approve session");
    assert_eq!(approved.state, SessionState::Approved);
    let ticket = approved
        .ticket
        .clone()
        .expect("approved session has a ticket");

    // --- candidate exchange through the control plane ----------------------
    let host_socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("host udp"));
    let controller_socket = Arc::new(
        UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("controller udp"),
    );
    let host_addr = host_socket.local_addr().expect("host addr");
    let controller_addr = controller_socket.local_addr().expect("controller addr");

    let host_candidate = CandidateDto {
        kind: "host".into(),
        address: host_addr.to_string(),
        priority: 100,
        protocol: "udp".into(),
        related: None,
    };
    let controller_candidate = CandidateDto {
        kind: "host".into(),
        address: controller_addr.to_string(),
        priority: 100,
        protocol: "udp".into(),
        related: None,
    };
    host_device_client
        .submit_candidates(session_id, vec![host_candidate])
        .await
        .expect("host candidates");
    controller
        .submit_candidates(session_id, vec![controller_candidate])
        .await
        .expect("controller candidates");
    let merged = controller
        .list_candidates(session_id)
        .await
        .expect("merged candidates");
    let remote_candidates: Vec<SocketAddr> = merged
        .candidates
        .iter()
        .filter_map(|candidate| candidate.address.parse::<SocketAddr>().ok())
        .filter(|addr| *addr != controller_addr)
        .collect();
    assert_eq!(
        remote_candidates,
        vec![host_addr],
        "the merged candidate list must contain the host address exactly once"
    );

    // --- establish the secured peer session --------------------------------
    let host_identity_for_task = host_identity.clone();
    let controller_noise_public = controller_identity.noise_static_public();
    let ticket_for_host = ticket.clone();
    let host_establish = tokio::spawn(async move {
        establish_host(
            host_socket,
            host_addr,
            &host_identity_for_task,
            Some(controller_noise_public),
            &ticket_for_host,
            SessionConfig::new(Role::Host, session_id, controller_addr),
            None,
            0,
        )
        .await
    });

    let mut controller_config = SessionConfig::new(Role::Controller, session_id, host_addr);
    controller_config.handshake_timeout = Duration::from_secs(5);
    let (controller_session, path) = establish_controller(
        controller_socket,
        controller_addr,
        &remote_candidates,
        None,
        &controller_identity,
        Some(host_identity.noise_static_public()),
        &ticket,
        controller_config,
    )
    .await
    .expect("controller session");
    assert_eq!(path, PathKind::Direct, "loopback must take the direct path");
    let host_session = host_establish
        .await
        .expect("host establish task")
        .expect("host session");

    // --- host runtime -------------------------------------------------------
    let capture = CaptureConfig {
        width: 320,
        height: 180,
        fps: 15,
        ..Default::default()
    };
    // A GOP longer than the whole test: the only IDR after the first one is the
    // one the host is forced to produce, so the 1 s bound below measures the
    // keyframe request, not a lucky GOP boundary.
    let mut encoder = EncoderConfig::new(320, 180, 15, 800);
    encoder.gop = 1_000;
    let receive_dir = temp_dir("receive");
    let mut host_config = HostRuntimeConfig::new("duplex-host", capture.clone(), encoder);
    host_config.source = CaptureSourceKind::Synthetic;
    host_config.receive_dir = receive_dir.clone();
    host_config.max_frames = None;
    host_config.permissions = full_permissions();
    host_config.clipboard_poll = Duration::from_millis(20);

    let sync_config = SyncConfig {
        poll_interval: Duration::from_millis(20),
        ..SyncConfig::default()
    };
    let host_clipboard = Arc::new(
        ClipboardSync::new(
            MemoryBackend::new(),
            host_device.device.id,
            sync_config.clone(),
        )
        .expect("host clipboard")
        .with_permission(true),
    );
    host_clipboard
        .write_local("from-host-clipboard")
        .await
        .expect("seed host clipboard");

    let recorded = Arc::new(Mutex::new(Vec::new()));
    let input = InputSession::new(
        RecordingPoster {
            events: Arc::clone(&recorded),
        },
        single_display_layout(320, 180),
        RateLimitPolicy::default(),
    );

    let (host_shutdown_tx, host_shutdown_rx) = oneshot::channel();
    let host_runtime = HostRuntime::new(session_id, host_config, Some(host_clipboard), Some(input));
    let host_task = tokio::spawn(host_runtime.run(host_session, host_shutdown_rx));

    // --- controller runtime -------------------------------------------------
    let controller_clipboard = Arc::new(
        ClipboardSync::new(
            MemoryBackend::new(),
            controller_device.device.id,
            sync_config,
        )
        .expect("controller clipboard")
        .with_permission(true),
    );
    let controller_runtime = ControllerRuntime {
        session_id,
        local_device: controller_device.device.id,
        config: ControllerRuntimeConfig {
            decoder: DecoderConfig::default(),
            clipboard_poll: Duration::from_millis(20),
            max_frames: None,
            device_name: "duplex-controller".into(),
            requested: full_permissions(),
        },
        clipboard: Some(controller_clipboard),
    };
    let controller_session = controller_runtime
        .start(controller_session)
        .expect("controller runtime");

    // Video: at least ten real decoded pictures.
    // 60s：整套测试并发跑时 ffmpeg 编解码会排队，30s 会偶发超时（P1 记录的真实抖动）。
    let stats = controller_session
        .wait_for_decoded_frames(10, Duration::from_secs(60))
        .await
        .expect("decode");
    assert!(
        stats.frames_received >= 10,
        "only {} video frames arrived",
        stats.frames_received
    );
    assert_eq!((stats.width, stats.height), (320, 180));
    assert!(stats.bytes_received > 0, "no video bytes arrived");

    // A keyframe request must produce a real IDR on the wire within a second.
    let before_keyframe = controller_session.stats();
    let requested_at = Instant::now();
    controller_session
        .send_peer(&PeerMessage::RequestKeyframe {
            reason: "e2e-keyframe-1s".to_string(),
        })
        .await
        .expect("send keyframe request");
    let after_keyframe = loop {
        let stats = controller_session.stats();
        if stats.keyframes > before_keyframe.keyframes {
            break stats;
        }
        assert!(
            Instant::now() < requested_at + Duration::from_secs(1),
            "no IDR within 1s of RequestKeyframe (before {:?}, now {:?})",
            before_keyframe,
            stats
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert!(
        after_keyframe.keyframe_requests >= 1,
        "the controller did not record its keyframe request: {after_keyframe:?}"
    );
    println!(
        "keyframe: IDR after {} ms (before {} keyframes, after {})",
        requested_at.elapsed().as_millis(),
        before_keyframe.keyframes,
        after_keyframe.keyframes
    );

    // Clipboard: host -> controller first, then controller -> host.
    wait_clipboard_applied(&controller_session, 1).await;
    controller_session
        .send_clipboard_text("from-controller-clipboard")
        .await
        .expect("send clipboard");

    // Input: two key events and a pointer move must reach the host.
    controller_session
        .send_input(InputEvent::Key {
            code: KeyCode::new(0x04),
            pressed: true,
            modifiers: 0,
        })
        .await
        .expect("key down");
    controller_session
        .send_input(InputEvent::Key {
            code: KeyCode::new(0x04),
            pressed: false,
            modifiers: 0,
        })
        .await
        .expect("key up");
    controller_session
        .send_input(InputEvent::PointerMove {
            x: 0.25,
            y: 0.5,
            absolute: true,
            display: 0,
        })
        .await
        .expect("pointer move");

    // File: controller -> host, with the protocol's digest verification.
    let payload = deterministic_bytes(256 * 1024, 21);
    let source_dir = temp_dir("source");
    let source = source_dir.join("duplex-payload.bin");
    std::fs::write(&source, &payload).expect("write source");
    let (expected_bytes, expected_sha) = er_files::hash::hash_file(&source)
        .await
        .expect("hash source");
    assert_eq!(expected_bytes, payload.len() as u64);
    let outcome = controller_session
        .send_file(
            &source,
            er_files::SenderConfig::default(),
            Duration::from_secs(60),
        )
        .await
        .expect("file transfer");
    assert_eq!(outcome.sha256, expected_sha, "sender digest mismatch");
    assert_eq!(outcome.bytes, expected_bytes);

    let controller_report = controller_session
        .finish(Duration::from_secs(10))
        .await
        .expect("controller report");
    assert!(
        controller_report.hello_acked,
        "controller never saw the HelloAck"
    );
    assert!(
        controller_report.stats.frames_decoded >= 10,
        "controller decoded only {} frames",
        controller_report.stats.frames_decoded
    );
    assert_eq!(controller_report.stats.width, 320);
    assert_eq!(
        controller_report.clipboard_last_text.as_deref(),
        Some("from-host-clipboard"),
        "host clipboard text did not reach the controller"
    );

    // The controller sent End; the host runtime must finish on its own.
    let host_report = tokio::time::timeout(Duration::from_secs(20), host_task)
        .await
        .expect("host task finished")
        .expect("host task joins")
        .expect("host report");
    let _ = host_shutdown_tx.send(());

    assert!(host_report.hello_acked, "host never answered the Hello");
    assert!(
        host_report.input_events >= 3,
        "host saw only {} input events",
        host_report.input_events
    );
    assert!(
        host_report.input_injected >= 3,
        "injector accepted only {} events",
        host_report.input_injected
    );
    assert!(
        matches!(
            recorded.lock().unwrap().first(),
            Some(PlatformEvent::Key { pressed: true, .. })
        ),
        "the first injected event was not a key press: {:?}",
        recorded.lock().unwrap()
    );
    assert!(
        host_report.clipboard_updates >= 1,
        "host saw no clipboard update"
    );
    assert_eq!(
        host_report.clipboard_last_text.as_deref(),
        Some("from-controller-clipboard"),
        "controller clipboard text did not reach the host"
    );
    assert!(
        host_report.video_frames_sent > 0,
        "host sent no encoded frames"
    );
    assert!(
        host_report.keyframe_requests >= 2,
        "host saw {} keyframe requests (controller-start + explicit)",
        host_report.keyframe_requests
    );
    assert!(
        host_report.video_forced_keyframes >= 1,
        "the media loop honored no keyframe request"
    );
    assert_eq!(
        host_report.files_received.len(),
        1,
        "host reported files: {:?} (failures {}): {:?}",
        host_report.files_received,
        host_report.file_failures,
        host_report.media_error
    );
    let received = &host_report.files_received[0];
    assert_eq!(received.bytes, payload.len() as u64);
    assert_eq!(received.sha256, expected_sha);
    let written = std::fs::read(&received.path).expect("read received file");
    assert_eq!(written, payload, "received bytes differ from the source");

    // The session must have closed through the peer End message, not a timeout.
    assert_eq!(controller_report.closed, None);
    assert!(
        host_report
            .closed
            .as_deref()
            .map(|reason| reason.contains("controller-finished"))
            .unwrap_or(false),
        "host closed for an unexpected reason: {:?}",
        host_report.closed
    );

    println!(
        "duplex e2e: decoded={} received={} host_sent={} keyframes={} input={} injected={}          clipboard(controller)={:?} clipboard(host)={:?} file={}B sha256={} path={}",
        controller_report.stats.frames_decoded,
        controller_report.stats.frames_received,
        host_report.video_frames_sent,
        host_report.video_keyframes,
        host_report.input_events,
        host_report.input_injected,
        controller_report.clipboard_last_text,
        host_report.clipboard_last_text,
        received.bytes,
        received.sha256,
        received.path.display()
    );

    std::fs::remove_dir_all(&receive_dir).ok();
    std::fs::remove_dir_all(&source_dir).ok();
}

/// A controller process that is killed never sends `End`. This test drives the
/// same real control plane and the same real Noise/UDP session, then makes the
/// controller go silent (its handle is dropped, so its runner stops sending)
/// without any shutdown signal from the host's caller. The host runtime must
/// bound the wait itself and report the idle timeout instead of hanging.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_bounds_the_session_when_the_controller_goes_silent() {
    init_tracing();
    let server = start_server().await;
    let email = format!("idle-{}@example.com", Id128::generate().encode());

    let mut owner = ControlClient::new(&server.http).expect("control client");
    let pair: TokenPair = owner
        .register(&email, PASSWORD, "Idle Owner")
        .await
        .expect("register");

    let host_identity = DeviceIdentity::generate();
    let controller_identity = DeviceIdentity::generate();

    let mut host_admin = ControlClient::new(&server.http).expect("host admin");
    host_admin.set_access_token(pair.access_token.clone());
    let host_device: DeviceRegisterResponse = host_admin
        .register_device(
            "idle-host",
            Capabilities::baseline(Platform::Macos),
            &encode_public_key(&host_identity.public_key()),
        )
        .await
        .expect("register host");

    let mut controller_admin = ControlClient::new(&server.http).expect("controller admin");
    controller_admin.set_access_token(pair.access_token.clone());
    let controller_device: DeviceRegisterResponse = controller_admin
        .register_device(
            "idle-controller",
            Capabilities::baseline(Platform::Macos),
            &encode_public_key(&controller_identity.public_key()),
        )
        .await
        .expect("register controller");

    let mut host_signal =
        SignalClient::connect(&server.ws, host_device.device.id, &host_device.device_token)
            .await
            .expect("host signalling");

    let mut controller = ControlClient::new(&server.http).expect("controller");
    controller.set_access_token(pair.access_token.clone());
    controller.set_device_token(controller_device.device_token.clone());
    let created = controller
        .create_session(SessionCreateRequest {
            target_device_id: host_device.device.id,
            permissions: Some(full_permissions()),
            mode: SessionMode::Control,
            reason: Some("idle timeout e2e".to_string()),
        })
        .await
        .expect("create session");
    let session_id: SessionId = created.id;
    let incoming = wait_for_incoming_session(&mut host_signal).await;
    assert_eq!(incoming.id, session_id);

    let mut host_device_client = ControlClient::new(&server.http).expect("host device client");
    host_device_client.set_device_token(host_device.device_token.clone());
    let approved = host_device_client
        .approve_session(session_id, None)
        .await
        .expect("approve session");
    let ticket = approved
        .ticket
        .clone()
        .expect("approved session has a ticket");

    let host_socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("host udp"));
    let controller_socket = Arc::new(
        UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("controller udp"),
    );
    let host_addr = host_socket.local_addr().expect("host addr");
    let controller_addr = controller_socket.local_addr().expect("controller addr");
    host_device_client
        .submit_candidates(
            session_id,
            vec![CandidateDto {
                kind: "host".into(),
                address: host_addr.to_string(),
                priority: 100,
                protocol: "udp".into(),
                related: None,
            }],
        )
        .await
        .expect("host candidates");
    controller
        .submit_candidates(
            session_id,
            vec![CandidateDto {
                kind: "host".into(),
                address: controller_addr.to_string(),
                priority: 100,
                protocol: "udp".into(),
                related: None,
            }],
        )
        .await
        .expect("controller candidates");

    let host_identity_for_task = host_identity.clone();
    let controller_noise_public = controller_identity.noise_static_public();
    let ticket_for_host = ticket.clone();
    let host_establish = tokio::spawn(async move {
        establish_host(
            host_socket,
            host_addr,
            &host_identity_for_task,
            Some(controller_noise_public),
            &ticket_for_host,
            SessionConfig::new(Role::Host, session_id, controller_addr),
            None,
            0,
        )
        .await
    });
    let (controller_handle, path) = establish_controller(
        controller_socket.clone(),
        controller_addr,
        &[host_addr],
        None,
        &controller_identity,
        Some(host_identity.noise_static_public()),
        &ticket,
        {
            let mut cfg = SessionConfig::new(Role::Controller, session_id, host_addr);
            cfg.handshake_timeout = Duration::from_secs(5);
            cfg
        },
    )
    .await
    .expect("controller session");
    assert_eq!(path, PathKind::Direct);
    let host_session = host_establish
        .await
        .expect("host establish task")
        .expect("host session");

    // The controller is "killed": its handle is dropped, so no Hello, no ping
    // and no End ever reaches the host. The socket stays bound, which is what a
    // frozen peer looks like on the wire.
    drop(controller_handle);

    let capture = CaptureConfig {
        width: 160,
        height: 96,
        fps: 10,
        ..Default::default()
    };
    let encoder = EncoderConfig::new(160, 96, 10, 400);
    let receive_dir = temp_dir("idle-receive");
    let mut host_config = HostRuntimeConfig::new("idle-host", capture, encoder);
    host_config.source = CaptureSourceKind::Synthetic;
    host_config.receive_dir = receive_dir.clone();
    host_config.idle_timeout = Some(Duration::from_millis(600));

    let (host_shutdown_tx, host_shutdown_rx) = oneshot::channel();
    let host_runtime =
        HostRuntime::<MemoryBackend, RecordingPoster>::new(session_id, host_config, None, None);
    let started = Instant::now();
    let task = tokio::spawn(host_runtime.run(host_session, host_shutdown_rx));

    // No shutdown signal is sent: only the idle bound can end this session.
    let report = tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .expect("host task finished; the idle bound did not fire")
        .expect("host task joins")
        .expect("host report");
    let elapsed = started.elapsed();
    let _ = host_shutdown_tx.send(());

    let closed = report.closed.clone().unwrap_or_default();
    assert!(
        closed.starts_with("idle-timeout"),
        "host closed for an unexpected reason: {closed:?}"
    );
    assert!(
        closed.contains("600ms"),
        "the idle bound must report the configured budget: {closed:?}"
    );
    assert!(
        elapsed >= Duration::from_millis(600) && elapsed < Duration::from_secs(8),
        "idle bound fired after {elapsed:?}"
    );
    assert!(
        !report.hello_acked,
        "the silent controller must not have produced a HelloAck"
    );
    assert_eq!(report.files_received.len(), 0);
    println!("idle e2e: closed={closed:?} elapsed={elapsed:?}");

    std::fs::remove_dir_all(&receive_dir).ok();
}

/// Forced-relay end-to-end: neither side is given a direct candidate. The only
/// path is the real er-server UDP relay, whose receive loop forwards opaque
/// datagrams between the host slot and the controller slot. The test asserts
/// the session really took the relay path, that video still arrives (>= 5 real
/// ffmpeg-decoded frames), and that a control message (key press) reaches the
/// host. Nothing about the transport is mocked: the relay is the production
/// `RelayService` bound to a loopback UDP port.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn forced_relay_carries_video_and_control() {
    init_tracing();
    let server = start_server_with_relay(true).await;
    let relay = server.relay.clone().expect("relay service must be enabled");
    let email = format!("relay-{}@example.com", Id128::generate().encode());

    let mut owner = ControlClient::new(&server.http).expect("control client");
    let pair: TokenPair = owner
        .register(&email, PASSWORD, "Relay Owner")
        .await
        .expect("register");

    let host_identity = DeviceIdentity::generate();
    let controller_identity = DeviceIdentity::generate();

    let mut host_admin = ControlClient::new(&server.http).expect("host admin");
    host_admin.set_access_token(pair.access_token.clone());
    let host_device: DeviceRegisterResponse = host_admin
        .register_device(
            "relay-host",
            Capabilities::baseline(Platform::Macos),
            &encode_public_key(&host_identity.public_key()),
        )
        .await
        .expect("register host");

    let mut controller_admin = ControlClient::new(&server.http).expect("controller admin");
    controller_admin.set_access_token(pair.access_token.clone());
    let controller_device: DeviceRegisterResponse = controller_admin
        .register_device(
            "relay-controller",
            Capabilities::baseline(Platform::Macos),
            &encode_public_key(&controller_identity.public_key()),
        )
        .await
        .expect("register controller");

    let mut host_signal =
        SignalClient::connect(&server.ws, host_device.device.id, &host_device.device_token)
            .await
            .expect("host signalling");

    let mut controller = ControlClient::new(&server.http).expect("controller");
    controller.set_access_token(pair.access_token.clone());
    controller.set_device_token(controller_device.device_token.clone());
    let created = controller
        .create_session(SessionCreateRequest {
            target_device_id: host_device.device.id,
            permissions: Some(full_permissions()),
            mode: SessionMode::Control,
            reason: Some("forced relay e2e".to_string()),
        })
        .await
        .expect("create session");
    let session_id: SessionId = created.id;
    let incoming = wait_for_incoming_session(&mut host_signal).await;
    assert_eq!(incoming.id, session_id);

    let mut host_device_client = ControlClient::new(&server.http).expect("host device client");
    host_device_client.set_device_token(host_device.device_token.clone());
    let approved = host_device_client
        .approve_session(session_id, None)
        .await
        .expect("approve session");
    let ticket = approved
        .ticket
        .clone()
        .expect("approved session has a ticket");

    // Deliberately no candidate submission: a direct path must not exist.
    let listed = controller
        .list_candidates(session_id)
        .await
        .expect("candidate list");
    assert!(
        listed.candidates.is_empty(),
        "forced relay test must not expose direct candidates: {:?}",
        listed.candidates
    );

    let allocation = controller
        .allocate_relay(session_id)
        .await
        .expect("relay allocation");
    let relay_addr: SocketAddr = allocation.endpoint.parse().expect("relay endpoint address");
    let relay_tag = allocation.tag;
    assert_ne!(relay_tag, 0, "relay tag must be a real allocation");

    let host_socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("host udp"));
    let controller_socket = Arc::new(
        UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("controller udp"),
    );
    let host_addr = host_socket.local_addr().expect("host addr");
    let controller_addr = controller_socket.local_addr().expect("controller addr");

    // Host: only the relay endpoint is known, and it announces itself to the
    // relay first so that the allocation has a host slot to forward to.
    let host_identity_for_task = host_identity.clone();
    let controller_noise_public = controller_identity.noise_static_public();
    let ticket_for_host = ticket.clone();
    let host_establish = tokio::spawn(async move {
        establish_host(
            host_socket,
            host_addr,
            &host_identity_for_task,
            Some(controller_noise_public),
            &ticket_for_host,
            {
                let mut cfg = SessionConfig::new(Role::Host, session_id, relay_addr);
                cfg.handshake_timeout = Duration::from_secs(10);
                cfg
            },
            Some(relay_addr),
            relay_tag,
        )
        .await
    });

    // Controller: an empty candidate list plus the relay allocation.
    let (controller_peer, path) = establish_controller(
        controller_socket,
        controller_addr,
        &[],
        Some((relay_addr, relay_tag)),
        &controller_identity,
        Some(host_identity.noise_static_public()),
        &ticket,
        {
            let mut cfg = SessionConfig::new(Role::Controller, session_id, relay_addr);
            cfg.handshake_timeout = Duration::from_secs(10);
            cfg
        },
    )
    .await
    .expect("controller session over relay");
    assert_eq!(
        path,
        PathKind::Relay,
        "with no candidates the session must take the relay path"
    );
    let host_peer = host_establish
        .await
        .expect("host establish task")
        .expect("host session over relay");

    let lease = relay
        .lease_info(session_id, er_server::util::now_ms())
        .expect("live relay lease");
    assert!(lease.host_bound, "the host slot never bound to the relay");
    assert!(
        lease.controller_bound,
        "the controller slot never bound to the relay"
    );

    // --- both production runtimes over the relayed session ------------------
    let capture = CaptureConfig {
        width: 160,
        height: 96,
        fps: 10,
        ..Default::default()
    };
    let encoder = EncoderConfig::new(160, 96, 10, 400);
    let receive_dir = temp_dir("relay-receive");
    let mut host_config = HostRuntimeConfig::new("relay-host", capture, encoder);
    host_config.source = CaptureSourceKind::Synthetic;
    host_config.receive_dir = receive_dir.clone();
    host_config.permissions = full_permissions();

    let (host_shutdown_tx, host_shutdown_rx) = oneshot::channel();
    let host_runtime =
        HostRuntime::<MemoryBackend, RecordingPoster>::new(session_id, host_config, None, None);
    let host_task = tokio::spawn(host_runtime.run(host_peer, host_shutdown_rx));

    let controller_runtime = ControllerRuntime::<MemoryBackend> {
        session_id,
        local_device: controller_device.device.id,
        config: ControllerRuntimeConfig {
            decoder: DecoderConfig::default(),
            clipboard_poll: Duration::from_millis(50),
            max_frames: None,
            device_name: "relay-controller".into(),
            requested: full_permissions(),
        },
        clipboard: None,
    };
    let controller_session = controller_runtime
        .start(controller_peer)
        .expect("controller runtime");

    let stats = controller_session
        .wait_for_decoded_frames(5, Duration::from_secs(30))
        .await
        .expect("decode over relay");
    assert!(
        stats.frames_received >= 5,
        "only {} video frames crossed the relay",
        stats.frames_received
    );
    assert!(
        stats.frames_decoded >= 5,
        "only {} frames decoded",
        stats.frames_decoded
    );

    // One control message: a key press must reach the host through the relay.
    controller_session
        .send_input(InputEvent::Key {
            code: KeyCode::new(0x04),
            pressed: true,
            modifiers: 0,
        })
        .await
        .expect("key down over relay");
    // Let the reliable control stream deliver it before the session closes.
    tokio::time::sleep(Duration::from_millis(400)).await;

    let controller_report = controller_session
        .finish(Duration::from_secs(10))
        .await
        .expect("controller report");
    let host_report = tokio::time::timeout(Duration::from_secs(20), host_task)
        .await
        .expect("host task finished")
        .expect("host task joins")
        .expect("host report");
    let _ = host_shutdown_tx.send(());

    assert!(
        controller_report.hello_acked,
        "controller never saw the HelloAck"
    );
    assert!(
        host_report.input_events >= 1,
        "the relayed key press never reached the host: {:?}",
        host_report
    );
    assert!(
        host_report.video_frames_sent >= 5,
        "host sent only {} frames over the relay",
        host_report.video_frames_sent
    );
    let forwarded = relay.stats().forwarded;
    assert!(
        forwarded > 0,
        "the real UDP relay forwarded no datagrams; the test did not exercise it"
    );

    println!(
        "forced relay e2e: path={path:?} tag={relay_tag} forwarded={} decoded={} received={} host_sent={} input={} closed={:?}",
        forwarded,
        controller_report.stats.frames_decoded,
        controller_report.stats.frames_received,
        host_report.video_frames_sent,
        host_report.input_events,
        host_report.closed
    );

    std::fs::remove_dir_all(&receive_dir).ok();
}
