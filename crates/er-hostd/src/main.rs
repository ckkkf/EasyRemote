//! EasyRemote host daemon.
//!
//! \`er-hostd --config <path>\` enrols this machine once (device identity + device
//! token in 0600 files), connects the signalling WebSocket and waits for
//! sessions. For each IncomingSession it approves according to configuration,
//! exchanges candidates through the control plane, establishes the Noise-secured
//! UDP session (direct path, relay fallback) and then runs the production host
//! runtime: capture -> encode -> session, input injection, clipboard receive and
//! file intake into \`receive_dir\`.
//!
//! Platform notes are reported honestly at start-up: macOS capture needs Screen
//! Recording permission and input injection needs Accessibility permission. When
//! either is missing the daemon still answers the session, logs the ER code and
//! keeps the other channels working.

use er_agent::control::{ControlClient, SignalClient};
use er_agent::session::{establish_host, Role, SessionConfig};
use er_clipboard::{ClipboardSync, PlatformBackend, SyncConfig};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_crypto::identity::DeviceIdentity;
use er_daemon::duplex::{
    default_input_policy, single_display_layout, HostRuntime, HostRuntimeConfig,
};
use er_daemon::node::{dial_candidates, ensure_device, NodeConfig};
use er_input::PlatformInputSession;
use er_media::capture::CaptureConfig;
use er_media::encode::EncoderConfig;
use er_proto::control::SignalServerToClient;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::UdpSocket;
use tokio::sync::oneshot;

const USAGE: &str = "EasyRemote 主机守护进程

用法:
  er-hostd --config <path>          启动守护进程
  er-hostd --print-config           打印配置模板（JSON）

配置字段见 docs/product/requirements.md 与 README 的“主机”一节。
";

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--print-config") {
        println!(
            "{}",
            serde_json::to_string_pretty(&NodeConfig::default()).expect("config template")
        );
        return;
    }
    let config_path = match args.iter().position(|arg| arg == "--config") {
        Some(index) => match args.get(index + 1) {
            Some(path) => path.clone(),
            None => fail("--config needs a path"),
        },
        None => {
            if args.iter().any(|arg| arg == "--help" || arg == "-h") {
                println!("{USAGE}");
                return;
            }
            fail("missing --config <path>")
        }
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    if let Err(err) = runtime.block_on(run(&config_path)) {
        eprintln!("er-hostd: {}: {}", err.code.token(), err.message);
        if let Some(detail) = &err.detail {
            eprintln!("  detail: {detail}");
        }
        std::process::exit(1);
    }
}

fn fail(message: &str) -> ! {
    eprintln!("er-hostd: {message}\n\n{USAGE}");
    std::process::exit(2);
}

async fn run(config_path: &str) -> Result<()> {
    let config = NodeConfig::load(config_path)?;
    std::fs::create_dir_all(&config.data_dir).map_err(|err| {
        EasyRemoteError::new(
            ErrorCode::InternalStorage,
            format!("cannot create {}: {err}", config.data_dir.display()),
        )
    })?;
    std::fs::create_dir_all(&config.receive_dir).map_err(|err| {
        EasyRemoteError::new(
            ErrorCode::InternalStorage,
            format!("cannot create {}: {err}", config.receive_dir.display()),
        )
    })?;
    let identity = DeviceIdentity::load_or_create(config.identity_path()).map_err(|err| {
        EasyRemoteError::new(ErrorCode::InternalStorage, "cannot load the device identity")
            .with_detail(format!("{err}"))
    })?;
    let mut client = ControlClient::new(&config.server_url)?;
    let stored = ensure_device(&config, &mut client, &identity).await?;
    let device_id = stored.device_id()?;
    tracing::info!(
        device = %stored.device_id,
        name = %stored.device_name,
        fingerprint = %identity.fingerprint(),
        server = %config.server_url,
        receive_dir = %config.receive_dir.display(),
        "host daemon ready"
    );
    tracing::info!(
        capture = ?config.capture_source,
        size = format_args!("{}x{}@{}", config.capture_width, config.capture_height, config.capture_fps),
        "media configuration"
    );
    if !cfg!(target_os = "macos") {
        tracing::warn!(
            "platform capture and input injection are only implemented on macOS in this build; \
             the session will answer but those channels report ER codes"
        );
    }

    let mut signal = SignalClient::connect(
        config.ws_url(),
        device_id,
        &stored.device_token,
    )
    .await
    .map_err(|err| {
        EasyRemoteError::new(
            err.code,
            "the signalling socket was rejected; delete device.json and restart to re-enrol",
        )
        .with_detail(err.message)
    })?;
    tracing::info!("signalling connected");

    loop {
        let message = match signal.recv().await {
            Some(message) => message,
            None => {
                tracing::warn!("signalling stream ended");
                break;
            }
        };
        match message {
            SignalServerToClient::Welcome { heartbeat_ms, .. } => {
                tracing::debug!(heartbeat_ms, "server welcome");
            }
            SignalServerToClient::IncomingSession { session } => {
                tracing::info!(
                    session = %session.id,
                    controller = %session.controller_name,
                    mode = ?session.mode,
                    permissions = %session.permissions.summary(),
                    "incoming session"
                );
                if !config.auto_approve {
                    let reason = "approval is disabled on this host (auto_approve = false)";
                    tracing::warn!(%reason);
                    let _ = client.deny_session(session.id, reason).await;
                    continue;
                }
                let session_id = session.id;
                if let Err(err) = run_session(&config, &mut client, &identity, session, device_id).await {
                    tracing::error!(code = %err.code.token(), message = %err.message, "session failed");
                    let _ = client
                        .end_session(session_id, Some(err.message.clone()))
                        .await;
                }
            }
            SignalServerToClient::Kicked { reason } => {
                tracing::error!(reason, "device token was revoked; re-enrol to continue");
                break;
            }
            SignalServerToClient::Error { code, message, fatal } => {
                if fatal {
                    tracing::error!(code = %code.token(), message, "fatal signalling error");
                    break;
                }
                tracing::warn!(code = %code.token(), message, "signalling error");
            }
            other => {
                tracing::debug!(message = ?other, "signalling message");
            }
        }
    }
    Ok(())
}

async fn run_session(
    config: &NodeConfig,
    client: &mut ControlClient,
    identity: &DeviceIdentity,
    session: er_proto::api::SessionDto,
    device_id: er_core::ids::DeviceId,
) -> Result<()> {
    use er_daemon::duplex::CaptureSourceKind;
    let approved = client.approve_session(session.id, None).await?;
    let ticket = approved.ticket.clone().ok_or_else(|| {
        EasyRemoteError::new(
            ErrorCode::SessionExpired,
            "the control plane approved the session without a ticket",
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
        .submit_candidates(session.id, dial_candidates(local))
        .await?;

    let relay = match client.allocate_relay(session.id).await {
        Ok(allocation) => er_daemon::node::parse_endpoint(&allocation.endpoint)
            .map(|endpoint| (endpoint, allocation.tag)),
        Err(err) => {
            tracing::info!(code = %err.code.token(), "relay is unavailable; direct path only");
            None
        }
    };

    let mut session_config = SessionConfig::new(
        Role::Host,
        session.id,
        SocketAddr::from(([127, 0, 0, 1], 9)),
    );
    session_config.handshake_timeout = std::time::Duration::from_secs(15);
    tracing::info!(
        session = %session.id,
        local = %local,
        relay = relay.is_some(),
        "waiting for the controller handshake"
    );
    let handle = establish_host(
        Arc::clone(&socket),
        local,
        identity,
        None,
        &ticket,
        session_config,
        relay.as_ref().map(|(endpoint, _)| *endpoint),
        relay.as_ref().map(|(_, tag)| *tag).unwrap_or(0),
    )
    .await?;
    tracing::info!(session = %session.id, remote = %handle.remote, "session established");

    let capture = CaptureConfig {
        width: config.capture_width,
        height: config.capture_height,
        fps: config.capture_fps,
        ..Default::default()
    };
    let mut encoder = EncoderConfig::new(
        config.capture_width,
        config.capture_height,
        config.capture_fps,
        config.bitrate_kbps,
    );
    encoder.gop = config.gop;
    let mut host_config = HostRuntimeConfig::new(&config.device_name, capture, encoder);
    host_config.source = if config.capture_source == CaptureSourceKind::Synthetic {
        CaptureSourceKind::Synthetic
    } else {
        CaptureSourceKind::Platform
    };
    host_config.receive_dir = config.receive_dir.clone();
    host_config.max_frames = config.max_frames;
    host_config.permissions = approved.permissions;
    host_config.clipboard_poll = std::time::Duration::from_millis(500);

    let layout = single_display_layout(config.capture_width, config.capture_height);
    let input = match PlatformInputSession::platform(layout, default_input_policy()) {
        Ok(session) => Some(session),
        Err(err) => {
            tracing::warn!(
                code = %err.code.token(),
                "input injection is unavailable (macOS Accessibility permission?): {}",
                err.message
            );
            None
        }
    };
    let clipboard = if config.clipboard_enabled {
        let sync = ClipboardSync::new(
            PlatformBackend::default(),
            device_id,
            SyncConfig::default(),
        )?;
        Some(Arc::new(
            sync.with_permission(config.clipboard_allow_remote_write),
        ))
    } else {
        None
    };

    let runtime = HostRuntime::new(session.id, host_config, clipboard, input);
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        tracing::info!("ctrl-c: ending the session");
        let _ = shutdown_tx.send(());
    });
    let report = runtime.run(handle, shutdown_rx).await?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    let _ = client
        .end_session(session.id, Some("host finished".to_string()))
        .await;
    tracing::info!(
        session = %session.id,
        hello = report.hello_acked,
        input = report.input_events,
        files = report.files_received.len(),
        "session finished"
    );
    Ok(())
}
