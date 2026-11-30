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
use er_agent::ws_media::{MediaBridgeEvent, MediaBridgeHost, WsMediaConfig};
use er_clipboard::{ClipboardSync, PlatformBackend, SyncConfig};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_crypto::identity::DeviceIdentity;
use er_daemon::duplex::{
    default_input_policy, single_display_layout, HostRuntime, HostRuntimeConfig,
};
use er_daemon::node::{ensure_device, write_session_report, NodeConfig, StoredDevice};
use er_daemon::web_host::{run_web_host, WebHostConfig, WebHostInbound, WebHostOutbound};
use er_input::{InputSession, PlatformInputSession, PlatformPoster};
use er_media::capture::CaptureConfig;
use er_media::encode::EncoderConfig;
use er_proto::control::SignalServerToClient;
use er_proto::peer::PeerMessage;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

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
            // 模板故意留空凭据（默认口令是安全问题），所以照抄不能直接启动。
            // 把「还差什么」直接印出来，比让用户从 validate 的错误里猜要省事。
            eprintln!();
            eprintln!("模板还差两个字段才能启动：email、password（填完再跑 --config）。");
            eprintln!("其余字段的默认值都是合法的（有用例钉住）。");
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
    // Sunshine is the host engine: capture, hardware encode and the GameStream
    // endpoint. It runs from the build in this repository (see
    // scripts/build_sunshine.sh), configured by us so the user never sees a port
    // or a password.
    let _sunshine = if config.sunshine_enabled {
        let password = format!("er-{:016x}", rand::random::<u64>());
        let sunshine_config = er_sunshine::SunshineConfig {
            work_dir: config.data_dir.join("sunshine"),
            sunshine_name: config.device_name.clone(),
            base_port: config.sunshine_base_port,
            username: "easyremote".to_string(),
            password,
            encoder: config.sunshine_encoder.clone(),
            ..Default::default()
        };
        match er_sunshine::SunshineHost::new(sunshine_config) {
            Ok(mut host) => match host.start().await {
                Ok(pid) => {
                    tracing::info!(pid, web = %host.web_url(), "Sunshine host engine is running");
                    Some(host)
                }
                Err(err) => {
                    tracing::warn!(error = %err, "Sunshine could not start; the host will not stream");
                    None
                }
            },
            Err(err) => {
                tracing::warn!(error = %err, "invalid Sunshine configuration");
                None
            }
        }
    } else {
        None
    };

    // Optional virtual network. A failure here is reported and the daemon keeps
    // running: direct paths and the control-plane relay do not depend on it.
    let network = er_daemon::network::start_if_enabled(config.mesh_enabled, &config.mesh);
    tracing::info!("{}", network.summary());

    let identity = DeviceIdentity::load_or_create(config.identity_path()).map_err(|err| {
        EasyRemoteError::new(
            ErrorCode::InternalStorage,
            "cannot load the device identity",
        )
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
    // Both production backends are platform gated: capture is ffmpeg avfoundation
    // on macOS and ffmpeg gdigrab on Windows, input is CGEventPost or SendInput.
    // Any other target answers the session but reports ER codes for those
    // channels, which is worth a warning at start-up.
    if !cfg!(any(target_os = "macos", target_os = "windows")) {
        tracing::warn!(
            "platform capture and input injection are implemented on macOS and Windows only; \
             the session will answer but those channels report ER codes"
        );
    }

    let mut signal = SignalClient::connect(config.ws_url(), device_id, &stored.device_token)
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
                    // 这里**没有「问用户」这条路**（G38）：守护进程只有一个布尔开关，
                    // 要么立刻同意、要么立刻拒绝。真正的 approval 策略需要托盘/窗口
                    // 把「要不要放行」摆到用户面前，等原生 UI 接上才有。
                    // 在此之前**宁可明确拒绝**，也不要假装在等——主控端会一直转圈。
                    let reason =
                        "this host has no approval UI yet (auto_approve = false);                          enable unattended or approve from the console";
                    tracing::warn!(%reason, "no approval prompt is available");
                    let _ = client.deny_session(session.id, reason).await;
                    continue;
                }
                let session_id = session.id;
                // Run each session on its own task. Awaiting it here meant a live
                // session (which can last minutes) blocked the signalling loop:
                // the host could not even see the next incoming session, let
                // alone approve it, and every other controller timed out.
                let session_config = config.clone();
                let session_identity = identity.clone();
                let session_stored = stored.clone();
                let session_client = match build_session_client(&config, &stored).await {
                    Ok(client) => client,
                    Err(err) => {
                        tracing::error!(code = %err.code.token(), message = %err.message, "cannot build a session client");
                        continue;
                    }
                };
                tokio::spawn(async move {
                    let mut client = session_client;
                    if let Err(err) = run_session(
                        &session_config,
                        &mut client,
                        &session_identity,
                        &session_stored,
                        session,
                        device_id,
                    )
                    .await
                    {
                        tracing::error!(code = %err.code.token(), message = %err.message, "session failed");
                        let _ = client
                            .end_session(session_id, Some(err.message.clone()))
                            .await;
                    }
                });
            }
            SignalServerToClient::Kicked { reason } => {
                tracing::error!(reason, "device token was revoked; re-enrol to continue");
                break;
            }
            SignalServerToClient::Error {
                code,
                message,
                fatal,
            } => {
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

/// A control client scoped to one session.
///
/// Sessions run on their own task, so they cannot share the signalling client:
/// that one is borrowed by the WebSocket loop. Session operations only need the
/// device token, which the stored enrolment already has.
mod session;
mod web;

use session::{build_session_client, run_session};
#[cfg(test)]
mod tests;
