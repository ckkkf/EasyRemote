//! er-cli doctor: prove what this machine can actually do.
//!
//! Every check either calls a real platform API / system facility or reports
//! honestly that the check cannot be performed here. Nothing is inferred from a
//! previous run, a configuration file or a hard-coded platform assumption:
//!
//! | check | how it is answered |
//! |---|---|
//! | screen_recording | CGPreflightScreenCaptureAccess() (TCC preflight, macOS) |
//! | accessibility | CGPreflightPostEventAccess(), the permission synthetic input needs |
//! | ffmpeg / h264_encoder / capture_devices | er_media::ProbeReport runs the installed ffmpeg |
//! | stun | a real RFC 5389 binding request over a fresh UDP socket |
//! | control_plane | real GET /api/v1/healthz and /api/v1/version |
//! | relay_udp | a real datagram, then a bounded wait for a reply or an ICMP refusal |
//!
//! Exit code: 0 when no check is an error (warnings are allowed and explained),
//! 1 when at least one check failed. --json prints the same report as JSON.

use er_agent::control::ControlClient;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_media::backends::{DeviceKind, ProbeReport};
use er_net::relay::{encode_datagram, slot, RelayHeader};
use er_net::stun;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;

/// Control plane probed when --server is not given.
pub const DEFAULT_SERVER: &str = "http://127.0.0.1:8787";
/// STUN server probed when --stun is not given.
pub const DEFAULT_STUN: &str = "stun.l.google.com:19302";
/// Per-probe budget unless --timeout-ms overrides it.
pub const DEFAULT_TIMEOUT_MS: u64 = 1500;

/// Outcome of one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Ok,
    Warn,
    Error,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Warn => "warn",
            Status::Error => "error",
        }
    }

    /// Severity order used to fold many checks into one summary status.
    pub fn rank(self) -> u8 {
        match self {
            Status::Ok => 0,
            Status::Warn => 1,
            Status::Error => 2,
        }
    }
}

impl std::fmt::Display for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One check: a verdict plus the evidence that produced it.
///
/// Deserialisable so acceptance-report can replay a doctor run recorded during
/// a drill instead of probing a control plane that has already stopped.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Check {
    /// Stable machine-readable identifier.
    pub name: String,
    pub status: Status,
    /// One line a human can act on.
    pub summary: String,
    /// What was actually observed (API return values, addresses, paths).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
}

impl Check {
    pub fn new(name: &str, status: Status, summary: impl Into<String>) -> Self {
        Self {
            name: name.to_string(),
            status,
            summary: summary.into(),
            evidence: Vec::new(),
        }
    }

    pub fn with_evidence<I, S>(mut self, items: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.evidence.extend(items.into_iter().map(Into::into));
        self
    }
}

/// Counts per status plus the worst status seen.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Summary {
    pub ok: usize,
    pub warn: usize,
    pub error: usize,
    pub status: Status,
}

impl Summary {
    pub fn from_checks(checks: &[Check]) -> Self {
        let mut summary = Summary {
            ok: 0,
            warn: 0,
            error: 0,
            status: Status::Ok,
        };
        for check in checks {
            match check.status {
                Status::Ok => summary.ok += 1,
                Status::Warn => summary.warn += 1,
                Status::Error => summary.error += 1,
            }
            if check.status.rank() > summary.status.rank() {
                summary.status = check.status;
            }
        }
        summary
    }
}

/// The whole doctor run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorReport {
    pub version: String,
    pub platform: String,
    pub server: String,
    pub stun: String,
    pub relay: Option<String>,
    pub checks: Vec<Check>,
    pub summary: Summary,
}

impl DoctorReport {
    pub fn exit_code(&self) -> i32 {
        if self.summary.error > 0 {
            1
        } else {
            0
        }
    }

    /// Human-readable rendering; --json uses serde_json instead.
    pub fn render_text(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "EasyRemote doctor ({} {})\n",
            self.version, self.platform
        ));
        for check in &self.checks {
            out.push_str(&format!(
                "  [{:<5}] {:<17} {}\n",
                check.status.as_str(),
                check.name,
                check.summary
            ));
            for item in &check.evidence {
                out.push_str(&format!("          - {item}\n"));
            }
        }
        out.push_str(&format!(
            "summary: {} ok, {} warn, {} error (overall {})\n",
            self.summary.ok,
            self.summary.warn,
            self.summary.error,
            self.summary.status.as_str()
        ));
        out
    }
}

/// Resolved command-line options.
#[derive(Debug, Clone)]
pub struct Options {
    pub json: bool,
    pub server: String,
    pub stun: String,
    pub relay: Option<String>,
    /// Local address the probes bind to (diagnosing a specific interface).
    pub bind: Option<IpAddr>,
    /// Explicit ffmpeg path; None uses PATH.
    pub ffmpeg: Option<PathBuf>,
    pub timeout: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            json: false,
            server: DEFAULT_SERVER.to_string(),
            stun: DEFAULT_STUN.to_string(),
            relay: None,
            bind: None,
            ffmpeg: None,
            timeout: Duration::from_millis(DEFAULT_TIMEOUT_MS),
        }
    }
}

fn flag_value(flags: &[String], name: &str) -> Option<String> {
    flags
        .iter()
        .position(|flag| flag == name)
        .and_then(|index| flags.get(index + 1).cloned())
}

fn has_flag(flags: &[String], name: &str) -> bool {
    flags.iter().any(|flag| flag == name)
}

/// Parse the flags doctor documents. Pure: no probing happens here.
pub fn parse_options(flags: &[String]) -> Result<Options> {
    let mut options = Options {
        json: has_flag(flags, "--json"),
        ..Options::default()
    };
    if let Some(server) = flag_value(flags, "--server") {
        if !server.starts_with("http://") && !server.starts_with("https://") {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                format!("--server must start with http:// or https:// (got {server})"),
            ));
        }
        options.server = server;
    }
    if let Some(relay) = flag_value(flags, "--relay") {
        options.relay = Some(relay);
    }
    if let Some(bind) = flag_value(flags, "--bind") {
        options.bind = Some(bind.parse::<IpAddr>().map_err(|_| {
            EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                format!("--bind is not an IP address: {bind}"),
            )
        })?);
    }
    if let Some(ffmpeg) = flag_value(flags, "--ffmpeg") {
        options.ffmpeg = Some(PathBuf::from(ffmpeg));
    }
    if let Some(timeout) = flag_value(flags, "--timeout-ms") {
        let parsed = timeout.parse::<u64>().map_err(|_| {
            EasyRemoteError::new(ErrorCode::ConfigInvalid, "--timeout-ms must be a number")
        })?;
        if parsed == 0 || parsed > 60_000 {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "--timeout-ms must be in 1..=60000",
            ));
        }
        options.timeout = Duration::from_millis(parsed);
    }
    Ok(options)
}

/// Run every check and return the report. Individual check failures become
/// error entries; this function only fails on a broken option.
pub async fn run(options: Options) -> Result<DoctorReport> {
    let probe = ProbeReport::detect(options.ffmpeg.as_deref());
    let mut checks = vec![
        screen_recording_check(),
        accessibility_check(),
        ffmpeg_check(&probe),
        h264_encoder_check(&probe),
        capture_devices_check(&probe),
    ];
    checks.push(stun_check(&options).await);
    checks.push(control_plane_check(&options).await);
    checks.push(relay_check(&options).await);
    let summary = Summary::from_checks(&checks);
    Ok(DoctorReport {
        version: er_core::version::APP_VERSION.to_string(),
        platform: er_core::version::platform_tag().to_string(),
        server: options.server.clone(),
        stun: options.stun.clone(),
        relay: options.relay.clone(),
        checks,
        summary,
    })
}

// ---------------------------------------------------------------------------
// Platform permissions
// ---------------------------------------------------------------------------

mod checks;
mod network;
#[cfg(test)]
mod tests;

pub use checks::*;
pub use network::*;
