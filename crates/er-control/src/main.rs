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

mod stream;
mod viewer;

use er_agent::control::ControlClient;
use er_agent::session::{establish_controller, Role, SessionConfig};
use er_clipboard::{ClipboardSync, PlatformBackend, SyncConfig};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_crypto::identity::DeviceIdentity;
use er_daemon::duplex::{ControllerRuntime, ControllerRuntimeConfig};
use er_daemon::node::{ensure_device, find_device, parse_endpoint, peer_addresses, NodeConfig};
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

const USAGE: &str = "EasyRemote 控制端

用法:
  er-control --config <path> devices
  er-control --config <path> connect --device <id|name> [选项]

connect 选项:
  --duration <秒>        会话保持时长（默认取配置 session_secs）
  --clipboard <文本>     向主机发送一次剪贴板文本
  --type <文本>          向主机发送一次文本输入
  --pointer <x>,<y>      把主机光标移到归一化坐标（0.0-1.0，相对 display 0）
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
    let command = match parse_command(&args, &config_path) {
        Ok(command) => command,
        Err(err) => {
            eprintln!("er-control: {}", err.message);
            std::process::exit(2);
        }
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let outcome = runtime.block_on(async {
        let config = NodeConfig::load(&config_path)?;
        match command {
            Command::Stream => run_stream(&args, config.data_dir.clone()).await,
            Command::Devices => list_devices(&config).await,
            Command::Connect => connect(&config, &args).await,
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

/// Options that consume the following argument. Knowing them keeps the
/// sub-command dispatch from mistaking a flag value for a command name.
const VALUE_FLAGS: &[&str] = &[
    "--config",
    "--device",
    "--duration",
    "--clipboard",
    "--type",
    "--pointer",
    "--send-file",
    "--expect-frames",
    // stream
    "--host",
    "--base-port",
    "--pin",
    "--seconds",
    "--dump",
    "--width",
    "--height",
    "--fps",
    "--bitrate",
    "--serve",
];

/// The sub-command this invocation runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    /// `devices`: list the account's devices and exit.
    Devices,
    /// `connect`: create a session and drive it.
    Connect,
    /// `stream`: talk GameStream to a host directly.
    Stream,
}

/// Walk the command line and return the sub-command. The first bare word that is
/// neither a flag, a flag value nor the configuration path wins; `connect` is
/// the default because it is the common case.
fn parse_command(args: &[String], config_path: &str) -> Result<Command> {
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg.starts_with("--") {
            index += if VALUE_FLAGS.contains(&arg.as_str()) { 2 } else { 1 };
            continue;
        }
        if arg == config_path {
            index += 1;
            continue;
        }
        return match arg.as_str() {
            "connect" => Ok(Command::Connect),
            "devices" => Ok(Command::Devices),
            "stream" => Ok(Command::Stream),
            other => Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                format!("unknown command {other}"),
            )),
        };
    }
    Ok(Command::Connect)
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

    let socket = Arc::new(er_daemon::node::bind_media_socket(config.bind_addr).await?);
    let local = socket
        .local_addr()
        .map_err(|err| EasyRemoteError::new(ErrorCode::NetNoCandidatePair, err.to_string()))?;
    let own_candidates = er_daemon::node::session_candidates(
        &socket,
        &config.stun_servers,
        Duration::from_millis(1500),
    )
    .await;
    client
        .submit_candidates(created.id, own_candidates.clone())
        .await?;
    let peers = wait_for_peers(
        &mut client,
        created.id,
        local,
        &own_candidates,
        Duration::from_secs(15),
    )
    .await?;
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
    if let Some(spec) = flag(args, "--pointer") {
        let (x, y) = parse_pointer(&spec)?;
        session
            .send_input(InputEvent::PointerMove {
                x,
                y,
                absolute: true,
                display: 0,
            })
            .await?;
        println!("input: pointer moved to {x:.3},{y:.3} (normalised, display 0)");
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

/// Parse the value of --pointer as two normalised fractions.
///
/// Normalised coordinates keep the CLI independent of the host's pixel
/// geometry; the host maps them onto the display it is capturing.
fn parse_pointer(spec: &str) -> Result<(f32, f32)> {
    let mut parts = spec.split(',');
    let (Some(x), Some(y), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(EasyRemoteError::new(
            ErrorCode::ConfigInvalid,
            format!("--pointer needs \"x,y\", got {spec:?}"),
        ));
    };
    let parse = |raw: &str, axis: &str| -> Result<f32> {
        let value: f32 = raw.trim().parse().map_err(|_| {
            EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                format!("--pointer {axis} is not a number: {raw:?}"),
            )
        })?;
        if !(0.0..=1.0).contains(&value) {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                format!("--pointer {axis}={value} is outside 0.0-1.0"),
            ));
        }
        Ok(value)
    };
    Ok((parse(x, "x")?, parse(y, "y")?))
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
    own_candidates: &[er_proto::api::CandidateDto],
    timeout: Duration,
) -> Result<Vec<SocketAddr>> {
    let deadline = Instant::now() + timeout;
    // Our own announcements come back in the merged list. Dialling them would
    // mean dialling ourselves, and treating them as "peers learned" would end
    // the wait before the other side has published anything.
    let ours: std::collections::HashSet<&str> = own_candidates
        .iter()
        .map(|candidate| candidate.address.as_str())
        .collect();
    loop {
        let merged = client.list_candidates(session_id).await?;
        let peers: Vec<SocketAddr> = peer_addresses(&merged.candidates, own)
            .into_iter()
            .filter(|address| !ours.contains(address.to_string().as_str()))
            .collect();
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

#[cfg(test)]
mod tests {
    use super::*;
    use er_daemon::node::StoredDevice;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| arg.to_string()).collect()
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|delta| delta.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "er-control-test-{tag}-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    /// Command dispatch: the sub-command is the first bare word, and neither a
    /// flag value nor the configuration path may be mistaken for it.
    #[test]
    fn parse_command_ignores_flags_values_and_the_config_path() {
        let config = "/etc/easyremote/control.json";
        assert_eq!(
            parse_command(&args(&["--config", config]), config).expect("default"),
            Command::Connect
        );
        assert_eq!(
            parse_command(&args(&["--config", config, "devices"]), config).expect("devices"),
            Command::Devices
        );
        assert_eq!(
            parse_command(&args(&["--config", config, "connect", "--device", "duplex-host"]), config)
                .expect("connect"),
            Command::Connect,
            "the --device value must not be read as a command"
        );
        assert_eq!(
            parse_command(
                &args(&["--config", config, "connect", "--send-file", "/tmp/devices"]),
                config
            )
            .expect("connect with a path that looks like a command"),
            Command::Connect
        );
        assert_eq!(
            parse_command(&args(&["--config", config, "devices", "--expect-frames", "3"]), config)
                .expect("devices"),
            Command::Devices
        );
        let err = parse_command(&args(&["--config", config, "teleport"]), config)
            .expect_err("unknown command");
        assert_eq!(err.code, ErrorCode::ConfigInvalid);
        assert!(err.message.contains("teleport"));
    }

    #[test]
    fn parse_pointer_accepts_normalised_pairs_and_rejects_the_rest() {
        assert_eq!(parse_pointer("0.25,0.75").expect("pair"), (0.25, 0.75));
        assert_eq!(parse_pointer("0,1").expect("edges"), (0.0, 1.0));
        assert_eq!(parse_pointer(" 0.5 , 0.5 ").expect("spaces"), (0.5, 0.5));

        for bad in ["", "0.5", "0.5,", ",0.5", "0.5,0.5,0.5", "a,0.5", "0.5,b", "1.5,0.5", "-0.1,0.5"] {
            let err = parse_pointer(bad).expect_err("must be rejected");
            assert_eq!(err.code, ErrorCode::ConfigInvalid, "input {bad:?}");
        }
        assert!(parse_pointer("2,2").unwrap_err().message.contains("outside"));
        assert!(parse_pointer("0.5,0.5,0.5")
            .unwrap_err()
            .message
            .contains("x,y"));
    }

    #[test]
    fn flag_extracts_only_wholly_matching_names() {
        let argv = args(&[
            "--config",
            "/etc/er.json",
            "connect",
            "--device",
            "host-1",
            "--duration",
            "12",
            "--clipboard",
            "",
        ]);
        assert_eq!(flag(&argv, "--device").as_deref(), Some("host-1"));
        assert_eq!(flag(&argv, "--duration").as_deref(), Some("12"));
        assert_eq!(flag(&argv, "--clipboard").as_deref(), Some(""));
        assert_eq!(flag(&argv, "--send-file"), None);
        assert_eq!(flag(&argv, "--config").as_deref(), Some("/etc/er.json"));
    }

    #[test]
    fn controller_config_is_validated_and_derives_the_ws_url() {
        let dir = temp_dir("config");
        let good = dir.join("control.json");
        std::fs::write(
            &good,
            r#"{
                "server_url": "https://remote.example:8443/",
                "email": "owner@example.com",
                "password": "secret",
                "device_name": "controller-1",
                "data_dir": "/tmp/er-data",
                "receive_dir": "/tmp/er-recv",
                "approve_timeout_secs": 45,
                "session_secs": 7,
                "capture_source": "synthetic"
            }"#,
        )
        .expect("write config");
        let config = NodeConfig::load(&good).expect("valid config");
        assert_eq!(config.approve_timeout_secs, 45);
        assert_eq!(config.session_secs, 7);
        assert_eq!(config.capture_source, er_daemon::duplex::CaptureSourceKind::Synthetic);
        assert_eq!(
            config.ws_url(),
            "wss://remote.example:8443/api/v1/ws",
            "https must map to wss and the trailing slash must not double"
        );
        assert_eq!(config.identity_path(), PathBuf::from("/tmp/er-data/identity.json"));

        // A missing server_url falls back to the documented default, but an
        // explicitly blank one is a configuration error, not a silent default.
        let blank_server = dir.join("blank.json");
        std::fs::write(
            &blank_server,
            r#"{"server_url":"   ","email":"a@b.c","password":"p"}"#,
        )
        .expect("write");
        assert_eq!(
            NodeConfig::load(&blank_server).expect_err("blank server_url").code,
            ErrorCode::ConfigInvalid
        );

        let no_password = dir.join("no-password.json");
        std::fs::write(&no_password, r#"{"server_url":"http://127.0.0.1:9","email":"a@b.c"}"#)
            .expect("write");
        assert_eq!(
            NodeConfig::load(&no_password).expect_err("empty password").code,
            ErrorCode::ConfigInvalid
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Identity and device token loading: a fresh data dir yields no token, a
    /// saved one is reused, and a corrupt device.json is reported as a storage
    /// error instead of silently re-enrolling.
    #[test]
    fn identity_and_device_token_loading() {
        let dir = temp_dir("identity");
        let identity_path = dir.join("identity.json");
        let identity = DeviceIdentity::load_or_create(&identity_path).expect("identity");
        assert!(identity_path.exists());
        assert!(
            StoredDevice::load(&dir).expect("absent").is_none(),
            "no device.json means this node has not enrolled yet"
        );

        let stored = StoredDevice {
            device_id: "dev_placeholder".to_string(),
            device_name: "controller-1".to_string(),
            device_token: "tok_placeholder".to_string(),
        };
        stored.save(&dir).expect("save token");
        let reloaded = StoredDevice::load(&dir).expect("load").expect("present");
        assert_eq!(reloaded.device_token, "tok_placeholder");
        assert_eq!(reloaded.device_name, "controller-1");

        std::fs::write(StoredDevice::path(&dir), b"{\"device_id\": 1}").expect("corrupt");
        assert_eq!(
            StoredDevice::load(&dir).expect_err("corrupt").code,
            ErrorCode::InternalStorage
        );

        let reloaded_identity = DeviceIdentity::load_or_create(&identity_path).expect("reuse");
        assert_eq!(
            reloaded_identity.fingerprint(),
            identity.fingerprint(),
            "the controller identity must be stable across runs"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}

/// Parse the flags that only `stream` uses and run it.
async fn run_stream(args: &[String], data_dir: std::path::PathBuf) -> Result<()> {
    let mut options = stream::StreamOptions {
        host: String::new(),
        base_port: 0,
        seconds: 10,
        width: 1280,
        height: 720,
        fps: 30,
        bitrate_kbps: 8000,
        ..Default::default()
    };
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].as_str();
        let value = args.get(index + 1).cloned().unwrap_or_default();
        match flag {
            "--host" => { options.host = value; index += 2 }
            "--base-port" => { options.base_port = value.parse().unwrap_or(0); index += 2 }
            "--pin" => { options.pin = value; index += 2 }
            "--seconds" => { options.seconds = value.parse().unwrap_or(10); index += 2 }
            "--dump" => { options.dump = Some(PathBuf::from(value)); index += 2 }
            "--width" => { options.width = value.parse().unwrap_or(1280); index += 2 }
            "--height" => { options.height = value.parse().unwrap_or(720); index += 2 }
            "--fps" => { options.fps = value.parse().unwrap_or(30); index += 2 }
            "--bitrate" => { options.bitrate_kbps = value.parse().unwrap_or(8000); index += 2 }
            "--serve" => { options.serve = value.parse().ok(); index += 2 }
            _ => index += 1,
        }
    }
    if options.host.is_empty() || options.base_port == 0 {
        return Err(EasyRemoteError::new(
            ErrorCode::ConfigInvalid,
            "stream needs --host and --base-port",
        ));
    }
    let received = stream::run(data_dir, options).await?;
    println!("received {received} access units");
    Ok(())
}