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

/// What the command line asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    /// Print the JSON configuration template and exit.
    PrintConfig,
    /// Print the usage block and exit.
    Help,
    /// Run the daemon with this configuration file.
    Run(std::path::PathBuf),
}

/// Map the configured silent-peer bound onto the runtime bound.
///
/// A configured 0 means "no bound"; the runtime takes Option<Duration>, so the
/// two spellings stay explicit instead of a magic u64 that `0` has to explain.
fn duplex_idle_timeout(config: &NodeConfig) -> Option<std::time::Duration> {
    if config.idle_timeout_secs == 0 {
        None
    } else {
        Some(std::time::Duration::from_secs(config.idle_timeout_secs))
    }
}

/// Parse arguments exactly the way the usage block documents them. Returning a
/// value instead of exiting keeps the dispatch testable.
fn parse_args(args: &[String]) -> std::result::Result<Action, String> {
    if args.iter().any(|arg| arg == "--print-config") {
        return Ok(Action::PrintConfig);
    }
    if let Some(index) = args.iter().position(|arg| arg == "--config") {
        return match args.get(index + 1) {
            Some(path) if !path.starts_with("--") => {
                Ok(Action::Run(std::path::PathBuf::from(path)))
            }
            _ => Err("--config needs a path".to_string()),
        };
    }
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        return Ok(Action::Help);
    }
    Err("missing --config <path>".to_string())
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let config_path = match parse_args(&args) {
        Ok(Action::PrintConfig) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&NodeConfig::default()).expect("config template")
            );
            return;
        }
        Ok(Action::Help) => {
            println!("{USAGE}");
            return;
        }
        Ok(Action::Run(path)) => path.to_string_lossy().to_string(),
        Err(message) => fail(&message),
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
    host_config.idle_timeout = duplex_idle_timeout(&config);
    if host_config.idle_timeout.is_none() {
        tracing::warn!("idle_timeout_secs = 0: a killed controller will leave this session open");
    }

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

#[cfg(test)]
mod tests {
    use super::*;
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
        assert!(!config.clipboard_allow_remote_write, "clipboard writes stay off by default");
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
            assert_eq!(mode, 0o600, "the device token file must not be group/world readable");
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
}

