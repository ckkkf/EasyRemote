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
use er_proto::api::{SessionCreateRequest, SessionDto, SessionMode, SessionState};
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

stream 选项（**调试用**，P7-T9 的 MJPEG 验证壳，不面向用户）:
  er-control stream --host <地址> [--base-port <端口>] [--pin <PIN>] [--seconds <秒>]
  --host <地址>          被控端地址
  --base-port <端口>     Sunshine 端口起点（默认 47984）
  --pin <PIN>            Sunshine 配对 PIN（G14 未闭环前仍要手输）
  --seconds <秒>         拉流时长
  --dump <路径>          把解码结果写文件（排障用）
  --width / --height     期望分辨率
  --fps <N> / --bitrate <kbps>
  --serve                起本地 MJPEG 预览服务（浏览器打开看画面）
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
            Command::Stream => connect::run_stream(&args, config.data_dir.clone()).await,
            Command::Devices => list_devices(&config).await,
            Command::Connect => connect::connect(&config, &args).await,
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
    /// `stream`: 直连主机拉流——**仅供调试**（P7-T9）。
    ///
    /// 这是 MJPEG 验证壳：用来在没有客户端 UI 的情况下确认握手、解码、输入链路。
    /// 产品形态是 P8 的 Flutter 客户端；这里不追求画质与延迟，P8 之后标 legacy。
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
            index += if VALUE_FLAGS.contains(&arg.as_str()) {
                2
            } else {
                1
            };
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
        EasyRemoteError::new(
            ErrorCode::InternalStorage,
            "cannot load the device identity",
        )
        .with_detail(format!("{err}"))
    })?;
    let mut client = ControlClient::new(&config.server_url)?;
    let stored = ensure_device(config, &mut client, &identity).await?;
    Ok((client, identity, stored.device_id))
}

async fn list_devices(config: &NodeConfig) -> Result<()> {
    let (mut client, identity, device_id) = login(config).await?;
    let devices = client.list_devices().await?.items;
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

pub(crate) mod connect;
#[cfg(test)]
mod tests;
