//! EasyRemote controller CLI.
//!
//! \`er-control --config <path> connect --device <id|name>\` logs in, lists the
//! account's devices, creates a session, waits for the host's approval,
//! exchanges candidates, establishes the peer session (direct path or relay)
//! and then decodes the real stream while reporting measured fps, bitrate and
//! round-trip latency. \`--clipboard\`, \`--type\` and \`--send-file\` exercise the
//! input, clipboard and file channels against the live session.
//!
//! \`er-control --config <path> devices\` prints the device list.

use er_agent::control::ControlClient;
use er_agent::session::{establish_controller, Role, SessionConfig};
use er_clipboard::{ClipboardSync, PlatformBackend, SyncConfig};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_crypto::identity::DeviceIdentity;
use er_daemon::duplex::{ControllerRuntime, ControllerRuntimeConfig};
use er_daemon::node::{
    dial_candidates, ensure_device, find_device, parse_endpoint, peer_addresses, NodeConfig,
};
use er_media::decode::DecoderConfig;
use er_proto::api::{
    SessionCreateRequest, SessionDto, SessionMode, SessionState,
};
use er_proto::capability::SessionPermissions;
use er_proto::input::InputEvent;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;

const USAGE: &str = "EasyRemote 控制端

用法:
  er-control --config <path> devices
  er-control --config <path> connect --device <id|name> [选项]

connect 选项:
  --duration <秒>        会话保持时长（默认取配置 session_secs）
  --clipboard <文本>     向主机发送一次剪贴板文本
  --type <文本>          向主机发送一次文本输入
  --send-file <路径>     向主机发送文件并校验 SHA-256
  --expect-frames <N>    等待 N 帧解码完成（默认 10，超时只告警）
";

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") || args.is_empty() {
        println!("{USAGE}");
        return;
    }
    let config_path = match flag(&args, "--config") {
        Some(path) => path,
        None => fail("missing --config <path>"),
    };
    let command = args
        .iter()
        .find(|arg| !arg.starts_with("--") && *arg != &config_path)
        .cloned()
        .unwrap_or_else(|| "connect".to_string());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let outcome = runtime.block_on(async {
        let config = NodeConfig::load(&config_path)?;
        match command.as_str() {
            "devices" => list_devices(&config).await,
            "connect" => connect(&config, &args).await,
            other => Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                format!("unknown command {other}"),
            )),
        }
    });
    if let Err(err) = outcome {
        eprintln!("er-control: {}: {}", err.code.token(), err.message);
        if let Some(detail) = &err.detail {
            eprintln!("  detail: {detail}");
        }
        std::process::exit(1);
    }
}

fn fail(message: &str) -> ! {
    eprintln!("er-control: {message}\n\n{USAGE}");
    std::process::exit(2);
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|arg| arg == name)
        .and_then(|index| args.get(index + 1))
        .cloned()
}

async fn login(config: &NodeConfig) -> Result<(ControlClient, DeviceIdentity, String)> {
    std::fs::create_dir_all(&config.data_dir).map_err(|err| {
        EasyRemoteError::new(
            ErrorCode::InternalStorage,
            format!("cannot create {}: {err}", config.data_dir.display()),
        )
    })?;
    let identity = DeviceIdentity::load_or_create(config.identity_path()).map_err(|err| {
        EasyRemoteError::new(ErrorCode::InternalStorage, "cannot load the device identity")
            .with_detail(format!("{err}"))
    })?;
    let mut client = ControlClient::new(&config.server_url)?;
    let stored = ensure_device(config, &mut client, &identity).await?;
    Ok((client, identity, stored.device_id))
}

async fn list_devices(config: &NodeConfig) -> Result<()> {
    let (mut client, identity, device_id) = login(config).await?;
    let devices = client.list_devices().await?;
    println!(
        "EasyRemote devices for {} (this device {}, fingerprint {})",
        config.email,
        device_id,
        identity.fingerprint()
    );
    for device in devices {
        println!(
            "  {:<28} {:<20} online={:<5} trusted={:<5} platform={} fingerprint={}",
            device.id.to_string(),
            device.name,
            device.online,
            device.trusted,
            device.platform,
            device.fingerprint
        );
    }
    Ok(())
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

async fn connect(config: &NodeConfig, args: &[String]) -> Result<()> {
    let selector = flag(args, "--device").ok_or_else(|| {
        EasyRemoteError::new(ErrorCode::ConfigInvalid, "connect needs --device <id|name>")
    })?;
    let duration = flag(args, "--duration")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(config.session_secs)
        .max(1);
    let expect_frames = flag(args, "--expect-frames")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(10);

    let (mut client, identity, device_id) = login(config).await?;
    let devices = client.list_devices().await?;
    let target = find_device(&devices, &selector).cloned().ok_or_else(|| {
        EasyRemoteError::new(
            ErrorCode::DeviceNotFound,
            format!("no device matches --device {selector}"),
        )
    })?;
    if target.id.to_string() == device_id {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionPermissionDenied,
            "cannot connect to this controller device",
        ));
    }
    tracing::info!(
        target = %target.name,
        device = %target.id,
        online = target.online,
        "creating session"
    );

    let created = client
        .create_session(SessionCreateRequest {
            target_device_id: target.id,
            permissions: Some(full_permissions()),
            mode: SessionMode::Control,
            reason: Some("er-control".to_string()),
        })
        .await?;
    println!("session {} created, waiting for host approval", created.id);
    let approved = wait_for_approval(&mut client, created.id, config.approve_timeout_secs).await?;
    let ticket = approved.ticket.clone().ok_or_else(|| {
        EasyRemoteError::new(
            ErrorCode::SessionExpired,
            "the approved session has no ticket",
        )
    })?;

    let socket = Arc::new(
        UdpSocket::bind("0.0.0.0:0")
            .await
            .map_err(|err| EasyRemoteError::new(ErrorCode::NetNoCandidatePair, err.to_string()))?,
    );
    let local = socket
        .local_addr()
        .map_err(|err| EasyRemoteError::new(ErrorCode::NetNoCandidatePair, err.to_string()))?;
    client
        .submit_candidates(created.id, dial_candidates(local))
        .await?;
    let peers = wait_for_peers(&mut client, created.id, local, Duration::from_secs(15)).await?;
    tracing::info!(count = peers.len(), local = %local, "peer candidates learned");

    let relay = match client.allocate_relay(created.id).await {
        Ok(allocation) => parse_endpoint(&allocation.endpoint)
            .map(|endpoint| (endpoint, allocation.tag)),
        Err(err) => {
            tracing::info!(code = %err.code.token(), "relay is unavailable; direct path only");
            None
        }
    };

    let mut session_config = SessionConfig::new(Role::Controller, created.id, peers[0]);
    session_config.handshake_timeout = Duration::from_secs(5);
    let (handle, path) = establish_controller(
        Arc::clone(&socket),
        local,
        &peers,
        relay,
        &identity,
        None,
        &ticket,
        session_config,
    )
    .await?;
    println!("session {} established over {}", created.id, path_label(path));

    let local_device = parse_device_id(&device_id)?;
    let clipboard = if config.clipboard_accept {
        let sync = ClipboardSync::new(
            PlatformBackend::default(),
            local_device,
            SyncConfig::default(),
        )?;
        Some(Arc::new(sync.with_permission(true)))
    } else {
        None
    };
    let runtime = ControllerRuntime {
        session_id: created.id,
        local_device,
        config: ControllerRuntimeConfig {
            decoder: DecoderConfig::default(),
            clipboard_poll: Duration::from_millis(300),
            max_frames: None,
            device_name: config.device_name.clone(),
            requested: full_permissions(),
        },
        clipboard,
    };
    let session = runtime.start(handle)?;

    match session
        .wait_for_decoded_frames(expect_frames, Duration::from_secs(20))
        .await
    {
        Ok(stats) => println!(
            "video: {} frames decoded at {}x{} ({} received, {} bytes)",
            stats.frames_decoded, stats.width, stats.height, stats.frames_received, stats.bytes_received
        ),
        Err(err) => eprintln!("warning: {err}"),
    }

    if let Some(text) = flag(args, "--clipboard") {
        session.send_clipboard_text(&text).await?;
        println!("clipboard: sent {} bytes", text.len());
    }
    if let Some(text) = flag(args, "--type") {
        session
            .send_input(InputEvent::Text { text: text.clone() })
            .await?;
        println!("input: sent {} characters", text.chars().count());
    }
    if let Some(path) = flag(args, "--send-file") {
        let path = PathBuf::from(path);
        let (bytes, sha256) = er_files::hash::hash_file(&path).await?;
        println!("file: sending {} ({} bytes, sha256 {sha256})", path.display(), bytes);
        let outcome = session
            .send_file(&path, er_files::SenderConfig::default(), Duration::from_secs(120))
            .await?;
        if outcome.sha256 != sha256 {
            return Err(EasyRemoteError::new(
                ErrorCode::FileHashMismatch,
                "the receiver acknowledged a different digest",
            ));
        }
        println!(
            "file: verified {} bytes, resumed_from={}, destination={:?}",
            outcome.bytes, outcome.resumed_from, outcome.destination
        );
    }

    let started = Instant::now();
    let deadline = started + Duration::from_secs(duration);
    let mut ticker = tokio::time::interval(Duration::from_secs(1));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    while Instant::now() < deadline {
        tokio::select! {
            _ = ticker.tick() => {}
            _ = tokio::signal::ctrl_c() => break,
        }
        let stats = session.stats();
        let elapsed = started.elapsed().as_secs_f64().max(0.001);
        let fps = stats.frames_decoded as f64 / elapsed;
        let kbps = stats.bytes_received as f64 * 8.0 / 1000.0 / elapsed;
        println!(
            "stats: decoded={} fps={fps:.1} kbps={kbps:.0} rtt={:.2}ms dropped={} clipboard={}",
            stats.frames_decoded,
            stats.rtt_us as f64 / 1000.0,
            stats.frames_dropped,
            stats.clipboard_applied
        );
    }

    let report = session.finish(Duration::from_secs(10)).await?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    let _ = client
        .end_session(created.id, Some("controller finished".to_string()))
        .await;
    Ok(())
}

fn parse_device_id(raw: &str) -> Result<er_core::ids::DeviceId> {
    raw.parse().map_err(|err| {
        EasyRemoteError::new(
            ErrorCode::AuthTokenInvalid,
            "the stored device id is not a valid identifier",
        )
        .with_detail(format!("{err:?}"))
    })
}

fn path_label(kind: er_net::path::PathKind) -> &'static str {
    match kind {
        er_net::path::PathKind::Direct => "direct P2P",
        er_net::path::PathKind::Relay => "relay",
    }
}

async fn wait_for_approval(
    client: &mut ControlClient,
    session_id: er_core::ids::SessionId,
    timeout_secs: u64,
) -> Result<SessionDto> {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(1));
    loop {
        let session = client.get_session(session_id).await?;
        match session.state {
            SessionState::Approved | SessionState::Active => return Ok(session),
            SessionState::Rejected => {
                return Err(EasyRemoteError::new(
                    ErrorCode::SessionRejectedByHost,
                    "the host rejected the session",
                ))
            }
            SessionState::Expired => {
                return Err(EasyRemoteError::new(
                    ErrorCode::SessionExpired,
                    "the session expired before approval",
                ))
            }
            SessionState::Ended => {
                return Err(EasyRemoteError::new(
                    ErrorCode::SessionExpired,
                    "the session ended before approval",
                ))
            }
            SessionState::Pending => {}
        }
        if Instant::now() >= deadline {
            return Err(EasyRemoteError::new(
                ErrorCode::SessionExpired,
                "timed out waiting for the host's approval",
            ));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn wait_for_peers(
    client: &mut ControlClient,
    session_id: er_core::ids::SessionId,
    own: SocketAddr,
    timeout: Duration,
) -> Result<Vec<SocketAddr>> {
    let deadline = Instant::now() + timeout;
    loop {
        let merged = client.list_candidates(session_id).await?;
        let peers = peer_addresses(&merged.candidates, own);
        if !peers.is_empty() {
            return Ok(peers);
        }
        if Instant::now() >= deadline {
            return Err(EasyRemoteError::new(
                ErrorCode::NetNoCandidatePair,
                "the host published no candidate address",
            ));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
