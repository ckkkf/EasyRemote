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

#[cfg(target_os = "macos")]
mod macos {
    //! The two TCC preflights this build depends on. Both are plain C functions
    //! in CoreGraphics; no Objective-C bridge is involved.

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        /// Screen Recording permission (macOS 10.15+). Side-effect free.
        pub fn CGPreflightScreenCaptureAccess() -> bool;
        /// Accessibility permission required to *post* synthetic events.
        pub fn CGPreflightPostEventAccess() -> bool;
    }
}

fn screen_recording_check() -> Check {
    #[cfg(target_os = "macos")]
    {
        let granted = unsafe { macos::CGPreflightScreenCaptureAccess() };
        let observed = if granted { "true" } else { "false" };
        let evidence = vec![
            format!("CGPreflightScreenCaptureAccess() = {observed}"),
            "granted per host process: System Settings > Privacy & Security > Screen Recording"
                .to_string(),
        ];
        if granted {
            Check::new(
                "screen_recording",
                Status::Ok,
                "屏幕录制权限已授予，可执行真实采集",
            )
            .with_evidence(evidence)
        } else {
            Check::new(
                "screen_recording",
                Status::Error,
                "缺少屏幕录制权限：真实采集会失败，主持久化配置需降级为 synthetic",
            )
            .with_evidence(evidence)
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        Check::new(
            "screen_recording",
            Status::Warn,
            "本构建只为 macOS 实现了平台采集，此平台无法验证屏幕录制权限",
        )
        .with_evidence(vec![format!(
            "target_os = {}; er-media 采集后端只有 macOS avfoundation 路径",
            std::env::consts::OS
        )])
    }
}

fn accessibility_check() -> Check {
    #[cfg(target_os = "macos")]
    {
        let granted = unsafe { macos::CGPreflightPostEventAccess() };
        let observed = if granted { "true" } else { "false" };
        let evidence = vec![
            format!("CGPreflightPostEventAccess() = {observed}"),
            "granted per host process: System Settings > Privacy & Security > Accessibility"
                .to_string(),
        ];
        if granted {
            Check::new(
                "accessibility",
                Status::Ok,
                "辅助功能权限已授予，可注入真实键鼠事件",
            )
            .with_evidence(evidence)
        } else {
            Check::new(
                "accessibility",
                Status::Error,
                "缺少辅助功能权限：输入注入会以 ER-8001 失败（采集/文件/剪贴板不受影响）",
            )
            .with_evidence(evidence)
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        Check::new(
            "accessibility",
            Status::Warn,
            "本构建只为 macOS 实现了输入注入，此平台无法验证辅助功能权限",
        )
        .with_evidence(vec![format!(
            "target_os = {}; macOS 后端用 CGPreflightPostEventAccess 预检，其它平台无等价 API",
            std::env::consts::OS
        )])
    }
}

// ---------------------------------------------------------------------------
// ffmpeg
// ---------------------------------------------------------------------------

/// Encoder names that denote hardware acceleration.
pub fn hardware_encoders(names: &[String]) -> Vec<String> {
    let mut out: Vec<String> = names
        .iter()
        .filter(|name| ProbeReport::is_hardware_encoder(name))
        .cloned()
        .collect();
    out.sort();
    out.dedup();
    out
}

fn ffmpeg_check(probe: &ProbeReport) -> Check {
    match &probe.ffmpeg {
        Some(install) => {
            let mut evidence = vec![
                format!("path = {}", install.path.display()),
                format!("version = {}", install.version),
                format!(
                    "encoders = {}, decoders = {}",
                    probe.encoders.len(),
                    probe.decoders.len()
                ),
            ];
            for error in &probe.errors {
                evidence.push(format!("probe warning: {error}"));
            }
            let status = if probe.errors.is_empty() {
                Status::Ok
            } else {
                Status::Warn
            };
            Check::new(
                "ffmpeg",
                status,
                format!("ffmpeg 可用：{}", install.version),
            )
            .with_evidence(evidence)
        }
        None => {
            let mut evidence = vec!["PATH 上未找到 ffmpeg；采集与编解码都无法启动".to_string()];
            evidence.extend(probe.errors.iter().cloned());
            evidence.push("macOS 安装：brew install ffmpeg".to_string());
            Check::new("ffmpeg", Status::Error, "ffmpeg 缺失").with_evidence(evidence)
        }
    }
}

fn h264_encoder_check(probe: &ProbeReport) -> Check {
    let hw = hardware_encoders(&probe.encoders);
    let mut evidence = Vec::new();
    if !hw.is_empty() {
        evidence.push(format!("硬件编码器: {}", hw.join(", ")));
    }
    if probe.encoders.is_empty() {
        evidence.push("ffmpeg -encoders 未返回任何编码器".to_string());
    }
    match probe.preferred_h264_encoder() {
        Some(name) => {
            let kind = if ProbeReport::is_hardware_encoder(name) {
                "硬件"
            } else {
                "软件"
            };
            evidence.push(format!(
                "首选 H.264 编码器 = {name}（{kind}）；macOS 候选顺序 h264_videotoolbox -> libx264"
            ));
            Check::new(
                "h264_encoder",
                Status::Ok,
                format!("H.264 编码器可用：{name}（{kind}）"),
            )
            .with_evidence(evidence)
        }
        None => {
            evidence.push("ffmpeg -encoders 中没有任何 H.264 编码器".to_string());
            Check::new(
                "h264_encoder",
                Status::Error,
                "没有可用的 H.264 编码器：视频通道会以 ER-5004 失败",
            )
            .with_evidence(evidence)
        }
    }
}

fn capture_devices_check(probe: &ProbeReport) -> Check {
    let screens: Vec<_> = probe.devices_of(DeviceKind::Screen).collect();
    let cameras = probe.devices_of(DeviceKind::Camera).count();
    let microphones = probe.devices_of(DeviceKind::Microphone).count();
    let mut evidence = vec![format!(
        "屏幕设备 {} 个，摄像头 {} 个，麦克风 {} 个",
        screens.len(),
        cameras,
        microphones
    )];
    for device in &screens {
        evidence.push(format!(
            "screen[{}] {} (input_format={})",
            device.index, device.name, device.input_format
        ));
    }
    if screens.is_empty() {
        evidence.push(
            "ffmpeg -list_devices 没有列出屏幕设备：通常是屏幕录制权限未授予，或无活动显示器"
                .to_string(),
        );
        Check::new(
            "capture_devices",
            Status::Warn,
            "ffmpeg 未列出屏幕采集设备",
        )
        .with_evidence(evidence)
    } else {
        Check::new(
            "capture_devices",
            Status::Ok,
            format!("ffmpeg 可枚举 {} 个屏幕采集设备", screens.len()),
        )
        .with_evidence(evidence)
    }
}

// ---------------------------------------------------------------------------
// Network
// ---------------------------------------------------------------------------

/// A NAT mapping is punchable when the reflexive address differs from the local
/// one; an identical address means we are directly on a public interface.
pub fn mapped_address_is_punchable(mapped: SocketAddr, local: SocketAddr) -> bool {
    mapped.ip() != local.ip()
}

async fn probe_socket(bind: Option<IpAddr>) -> Result<UdpSocket> {
    let addr = SocketAddr::new(bind.unwrap_or(IpAddr::from([0, 0, 0, 0])), 0);
    UdpSocket::bind(addr)
        .await
        .map_err(|err| EasyRemoteError::new(ErrorCode::NetNoCandidatePair, err.to_string()))
}

/// Split a STUN server string into (host, port). Pure so it can be tested.
///
/// Accepts "stun:host:port", "host:port", "host" (port 3478) and bracketed IPv6
/// literals; numeric SocketAddr forms are handled by the caller before this.
pub fn stun_host_port(raw: &str) -> Result<(String, u16)> {
    let trimmed = raw.trim().strip_prefix("stun:").unwrap_or(raw.trim());
    if trimmed.is_empty() {
        return Err(EasyRemoteError::new(
            ErrorCode::ConfigInvalid,
            "empty STUN server",
        ));
    }
    let (host, port) = if let Some(rest) = trimmed.strip_prefix('[') {
        // [::1]:3478 or [::1]
        match rest.split_once(']') {
            Some((host, tail)) => {
                let port = tail.strip_prefix(':').and_then(|p| p.parse::<u16>().ok());
                (host.to_string(), port)
            }
            None => {
                return Err(EasyRemoteError::new(
                    ErrorCode::ConfigInvalid,
                    format!("unbalanced IPv6 literal in STUN server {raw}"),
                ))
            }
        }
    } else {
        match trimmed.rsplit_once(':') {
            // A single colon with a numeric tail is a port; a bare IPv6 address
            // has more than one colon and is left alone.
            Some((host, tail)) if tail.parse::<u16>().is_ok() && !host.contains(':') => {
                (host.to_string(), tail.parse::<u16>().ok())
            }
            _ => (trimmed.to_string(), None),
        }
    };
    Ok((host, port.unwrap_or(3478)))
}

/// Resolve a STUN server string to a socket address (DNS allowed).
pub async fn resolve_stun(raw: &str) -> Result<SocketAddr> {
    let trimmed = raw.trim().strip_prefix("stun:").unwrap_or(raw.trim());
    if let Ok(addr) = trimmed.parse::<SocketAddr>() {
        return Ok(addr);
    }
    let (host, port) = stun_host_port(raw)?;
    let mut addresses = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|err| {
            EasyRemoteError::new(
                ErrorCode::NetStunTimeout,
                format!("cannot resolve STUN server {host}: {err}"),
            )
        })?;
    addresses.next().ok_or_else(|| {
        EasyRemoteError::new(
            ErrorCode::NetStunTimeout,
            format!("STUN server {host} resolved to no address"),
        )
    })
}

async fn stun_check(options: &Options) -> Check {
    let socket = match probe_socket(options.bind).await {
        Ok(socket) => socket,
        Err(err) => {
            return Check::new("stun", Status::Error, "无法创建 UDP 探测套接字")
                .with_evidence(vec![err.message])
        }
    };
    let local = match socket.local_addr() {
        Ok(addr) => addr,
        Err(err) => {
            return Check::new("stun", Status::Error, "无法读取本地套接字地址")
                .with_evidence(vec![err.to_string()])
        }
    };
    let server = match resolve_stun(&options.stun).await {
        Ok(server) => server,
        Err(err) => {
            return Check::new("stun", Status::Error, "STUN 服务器地址无法解析")
                .with_evidence(vec![err.message])
        }
    };
    let started = Instant::now();
    match stun::query(&socket, server, options.timeout, 2).await {
        Ok(result) => {
            let punchable = mapped_address_is_punchable(result.mapped, local);
            let mut evidence = vec![
                format!("local = {local}"),
                format!("server = {}", result.server),
                format!("mapped = {}", result.mapped),
                format!("rtt = {:.1} ms", result.rtt.as_secs_f64() * 1000.0),
                format!(
                    "punchable = {punchable}（映射地址{}本地地址）",
                    if punchable { "不同于" } else { "等于" }
                ),
            ];
            if !punchable {
                evidence.push(
                    "映射地址与本地地址相同：本机可能直接持有公网地址，或中间设备透明转发"
                        .to_string(),
                );
            }
            Check::new(
                "stun",
                Status::Ok,
                format!("STUN 可达，公网映射 {}", result.mapped),
            )
            .with_evidence(evidence)
        }
        Err(err) => {
            let mut evidence = vec![
                format!("local = {local}"),
                format!("server = {server}"),
                format!("error = {}: {}", err.code.token(), err.message),
                format!(
                    "budget = {} ms x 2 次尝试，实际耗时 {} ms",
                    options.timeout.as_millis(),
                    started.elapsed().as_millis()
                ),
                "未收到 binding response：出站 UDP 被封、DNS 失败或该 STUN 服务器不可达；局域网候选与中继路径仍可用"
                    .to_string(),
            ];
            if let Some(detail) = err.detail {
                evidence.push(format!("detail = {detail}"));
            }
            Check::new("stun", Status::Warn, "STUN 未拿到映射地址").with_evidence(evidence)
        }
    }
}

/// Verdict for the control-plane check, separated so it can be unit-tested.
pub fn evaluate_health(status: &str, database: &str) -> (Status, String) {
    match (status, database) {
        ("ok", "ok") => (Status::Ok, "控制面健康，数据库可用".to_string()),
        ("ok", other) => (
            Status::Warn,
            format!("控制面在线但数据库状态为 {other}"),
        ),
        (other, db) => (
            Status::Warn,
            format!("控制面状态为 {other}（database={db}）"),
        ),
    }
}

async fn control_plane_check(options: &Options) -> Check {
    let mut client = match ControlClient::with_timeout(&options.server, options.timeout) {
        Ok(client) => client,
        Err(err) => {
            return Check::new("control_plane", Status::Error, "控制面地址不可用")
                .with_evidence(vec![err.message])
        }
    };
    let health = match client.health().await {
        Ok(health) => health,
        Err(err) => {
            return Check::new(
                "control_plane",
                Status::Error,
                format!("无法访问 {}/api/v1/healthz", options.server),
            )
            .with_evidence(vec![
                format!("error = {}: {}", err.code.token(), err.message),
                "启动控制面：cargo run -p er-server -- --config deploy/server.example.json（或传 --server）"
                    .to_string(),
            ]);
        }
    };
    let (mut status, summary) = evaluate_health(&health.status, &health.database);
    let mut evidence = vec![
        format!(
            "GET {}/api/v1/healthz -> status={} database={}",
            options.server, health.status, health.database
        ),
        format!(
            "server version = {}, uptime = {} s",
            health.version, health.uptime_secs
        ),
    ];
    match client.version().await {
        Ok(version) => evidence.push(format!(
            "GET /api/v1/version -> latest={} min_supported={} protocol={}",
            version.latest_version, version.min_supported_version, version.protocol_version
        )),
        Err(err) => {
            if status == Status::Ok {
                status = Status::Warn;
            }
            evidence.push(format!(
                "/api/v1/version 失败：{}: {}",
                err.code.token(),
                err.message
            ));
        }
    }
    Check::new("control_plane", status, summary).with_evidence(evidence)
}

/// What a relay probe saw. Split from the IO so the verdict is testable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayProbeOutcome {
    /// The relay answered a datagram (bytes, elapsed ms).
    Replied { bytes: usize, elapsed_ms: u128 },
    /// ICMP port unreachable: nothing is listening on that UDP port.
    Refused,
    /// Any other socket error.
    Failed(String),
    /// No reply inside the budget.
    TimedOut { elapsed_ms: u128 },
}

/// Map a relay probe outcome onto a verdict and a one-line explanation.
pub fn evaluate_relay_probe(outcome: &RelayProbeOutcome) -> (Status, String) {
    match outcome {
        RelayProbeOutcome::Replied { bytes, elapsed_ms } => (
            Status::Ok,
            format!("中继回包 {bytes} 字节（{elapsed_ms} ms）"),
        ),
        RelayProbeOutcome::Refused => (
            Status::Error,
            "UDP 端口关闭（收到 ICMP port unreachable）".to_string(),
        ),
        RelayProbeOutcome::Failed(reason) => (
            Status::Error,
            format!("探测发送/接收失败：{reason}"),
        ),
        RelayProbeOutcome::TimedOut { elapsed_ms } => (
            Status::Warn,
            format!("已发探针，{elapsed_ms} ms 内无回包"),
        ),
    }
}

async fn relay_check(options: &Options) -> Check {
    let Some(raw) = options.relay.clone() else {
        return Check::new(
            "relay_udp",
            Status::Warn,
            "未配置中继端点，未做 UDP 可达性探测",
        )
        .with_evidence(vec![
            "传 --relay HOST:PORT 探测；er-server 的默认中继是 0.0.0.0:3479".to_string(),
            "中继只在同一 allocation 的两个 slot 之间转发，不响应未知 tag，所以“有回包”不是可达性的必要条件"
                .to_string(),
        ]);
    };
    let endpoint = match raw.parse::<SocketAddr>() {
        Ok(endpoint) => endpoint,
        Err(_) => {
            return Check::new("relay_udp", Status::Error, "中继端点无法解析")
                .with_evidence(vec![format!("--relay {raw} 不是 HOST:PORT")])
        }
    };
    let socket = match probe_socket(options.bind).await {
        Ok(socket) => socket,
        Err(err) => {
            return Check::new("relay_udp", Status::Error, "无法创建 UDP 探测套接字")
                .with_evidence(vec![err.message])
        }
    };
    if let Err(err) = socket.connect(endpoint).await {
        return Check::new("relay_udp", Status::Error, "无法连接到中继端点")
            .with_evidence(vec![format!("{endpoint}: {err}")]);
    }
    let local = socket
        .local_addr()
        .map(|addr| addr.to_string())
        .unwrap_or_else(|_| "unknown".to_string());
    // A syntactically valid relay header with an allocation tag that cannot
    // exist (0): the relay drops it as an unknown tag instead of forwarding.
    let probe = encode_datagram(
        RelayHeader {
            tag: 0,
            from: slot::HOST,
        },
        b"easyremote-doctor-probe",
    );
    let started = Instant::now();
    let outcome = match socket.send(&probe).await {
        Ok(_) => {
            let mut buf = [0u8; 256];
            match tokio::time::timeout(options.timeout, socket.recv(&mut buf)).await {
                Ok(Ok(bytes)) => RelayProbeOutcome::Replied {
                    bytes,
                    elapsed_ms: started.elapsed().as_millis(),
                },
                Ok(Err(err)) if err.kind() == std::io::ErrorKind::ConnectionRefused => {
                    RelayProbeOutcome::Refused
                }
                Ok(Err(err)) => RelayProbeOutcome::Failed(err.to_string()),
                Err(_) => RelayProbeOutcome::TimedOut {
                    elapsed_ms: started.elapsed().as_millis(),
                },
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::ConnectionRefused => RelayProbeOutcome::Refused,
        Err(err) => RelayProbeOutcome::Failed(err.to_string()),
    };
    let (status, summary) = evaluate_relay_probe(&outcome);
    let mut evidence = vec![
        format!("endpoint = {endpoint}"),
        format!("local = {local}"),
        format!(
            "probe = {} 字节（tag=0 slot=HOST，中继会当作未知 tag 丢弃）",
            probe.len()
        ),
        format!("outcome = {outcome:?}"),
    ];
    if let RelayProbeOutcome::TimedOut { .. } = outcome {
        evidence.push(
            "无回包是预期行为：中继收到未知 tag 时静默丢弃，不回显；要证明转发可用需要一次真实 allocation"
                .to_string(),
        );
        evidence.push("只有“端口关闭”（ICMP refused）才是硬失败".to_string());
    }
    Check::new("relay_udp", status, summary).with_evidence(evidence)
}

/// Print the report (text or JSON) and return the process exit code.
pub async fn run_command(flags: &[String]) -> Result<i32> {
    let options = parse_options(flags)?;
    let json = options.json;
    let report = run(options).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", report.render_text());
    }
    Ok(report.exit_code())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(name: &str, status: Status) -> Check {
        Check::new(name, status, "test")
    }

    #[test]
    fn summary_counts_every_status_and_folds_to_the_worst() {
        let summary = Summary::from_checks(&[
            check("a", Status::Ok),
            check("b", Status::Ok),
            check("c", Status::Warn),
            check("d", Status::Error),
        ]);
        assert_eq!((summary.ok, summary.warn, summary.error), (2, 1, 1));
        assert_eq!(summary.status, Status::Error);

        let warned = Summary::from_checks(&[check("a", Status::Ok), check("b", Status::Warn)]);
        assert_eq!(warned.status, Status::Warn, "a warning must outrank ok");

        let empty = Summary::from_checks(&[]);
        assert_eq!(empty.status, Status::Ok);
        assert_eq!((empty.ok, empty.warn, empty.error), (0, 0, 0));
    }

    #[test]
    fn report_exit_code_only_fails_on_errors() {
        let checks = vec![check("a", Status::Ok), check("b", Status::Warn)];
        let report = DoctorReport {
            version: "0.1.0".to_string(),
            platform: "macos-aarch64".to_string(),
            server: DEFAULT_SERVER.to_string(),
            stun: DEFAULT_STUN.to_string(),
            relay: None,
            summary: Summary::from_checks(&checks),
            checks,
        };
        assert_eq!(report.exit_code(), 0, "warnings are not failures");
        assert!(report.render_text().contains("warn"));

        let mut failing = report.clone();
        failing.checks.push(check("c", Status::Error));
        failing.summary = Summary::from_checks(&failing.checks);
        assert_eq!(failing.exit_code(), 1);
        assert_eq!(failing.summary.error, 1);
    }

    #[test]
    fn status_serialises_lowercase_and_orders_by_severity() {
        assert_eq!(serde_json::to_string(&Status::Ok).unwrap(), "\"ok\"");
        assert_eq!(serde_json::to_string(&Status::Warn).unwrap(), "\"warn\"");
        assert_eq!(serde_json::to_string(&Status::Error).unwrap(), "\"error\"");
        assert!(Status::Ok.rank() < Status::Warn.rank());
        assert!(Status::Warn.rank() < Status::Error.rank());
    }

    #[test]
    fn options_parse_defaults_and_reject_bad_values() {
        let defaults = parse_options(&[]).expect("defaults");
        assert_eq!(defaults.server, DEFAULT_SERVER);
        assert_eq!(defaults.stun, DEFAULT_STUN);
        assert!(defaults.relay.is_none());
        assert!(!defaults.json);
        assert_eq!(defaults.timeout, Duration::from_millis(DEFAULT_TIMEOUT_MS));

        let args: Vec<String> = [
            "--json",
            "--server",
            "https://remote.example:8443",
            "--relay",
            "127.0.0.1:3479",
            "--bind",
            "127.0.0.1",
            "--ffmpeg",
            "/opt/homebrew/bin/ffmpeg",
            "--timeout-ms",
            "2500",
        ]
        .iter()
        .map(|value| value.to_string())
        .collect();
        let options = parse_options(&args).expect("full flags");
        assert!(options.json);
        assert_eq!(options.server, "https://remote.example:8443");
        assert_eq!(options.relay.as_deref(), Some("127.0.0.1:3479"));
        assert_eq!(options.bind, Some(IpAddr::from([127, 0, 0, 1])));
        assert_eq!(
            options.ffmpeg,
            Some(PathBuf::from("/opt/homebrew/bin/ffmpeg"))
        );
        assert_eq!(options.timeout, Duration::from_millis(2500));

        let bad = |list: &[&str]| -> ErrorCode {
            parse_options(&list.iter().map(|v| v.to_string()).collect::<Vec<_>>())
                .expect_err("must be rejected")
                .code
        };
        assert_eq!(
            bad(&["--server", "127.0.0.1:8787"]),
            ErrorCode::ConfigInvalid
        );
        assert_eq!(bad(&["--bind", "not-an-ip"]), ErrorCode::ConfigInvalid);
        assert_eq!(bad(&["--timeout-ms", "0"]), ErrorCode::ConfigInvalid);
        assert_eq!(bad(&["--timeout-ms", "60001"]), ErrorCode::ConfigInvalid);
        assert_eq!(bad(&["--timeout-ms", "abc"]), ErrorCode::ConfigInvalid);
    }

    #[test]
    fn only_hardware_encoder_names_are_reported() {
        let names: Vec<String> = [
            "libx264",
            "h264_videotoolbox",
            "aac",
            "hevc_videotoolbox",
            "h264_nvenc",
            "png",
        ]
        .iter()
        .map(|name| name.to_string())
        .collect();
        let hw = hardware_encoders(&names);
        assert_eq!(
            hw,
            vec![
                "h264_nvenc".to_string(),
                "h264_videotoolbox".to_string(),
                "hevc_videotoolbox".to_string()
            ],
            "only names carrying a hardware marker, sorted and deduplicated"
        );
        assert!(hardware_encoders(&["libx264".to_string()]).is_empty());
    }

    #[test]
    fn health_verdict_separates_degraded_from_healthy() {
        assert_eq!(evaluate_health("ok", "ok").0, Status::Ok);
        let (status, summary) = evaluate_health("ok", "unavailable");
        assert_eq!(status, Status::Warn);
        assert!(summary.contains("unavailable"));
        assert_eq!(evaluate_health("degraded", "ok").0, Status::Warn);
    }

    #[test]
    fn relay_probe_verdicts_match_the_protocol_expectations() {
        let (status, summary) =
            evaluate_relay_probe(&RelayProbeOutcome::Replied { bytes: 12, elapsed_ms: 3 });
        assert_eq!(status, Status::Ok);
        assert!(summary.contains("12"));

        assert_eq!(
            evaluate_relay_probe(&RelayProbeOutcome::Refused).0,
            Status::Error
        );

        let (status, _) = evaluate_relay_probe(&RelayProbeOutcome::TimedOut { elapsed_ms: 1500 });
        assert_eq!(
            status,
            Status::Warn,
            "a silent relay is expected: it drops unknown tags instead of answering"
        );

        assert_eq!(
            evaluate_relay_probe(&RelayProbeOutcome::Failed("boom".to_string())).0,
            Status::Error
        );
    }

    #[test]
    fn stun_server_strings_split_into_host_and_default_port() {
        assert_eq!(
            stun_host_port("stun.l.google.com:19302").expect("host:port"),
            ("stun.l.google.com".to_string(), 19302)
        );
        assert_eq!(
            stun_host_port("stun:stun.l.google.com").expect("stun: scheme, default port"),
            ("stun.l.google.com".to_string(), 3478)
        );
        assert_eq!(
            stun_host_port("[2001:db8::1]:3478").expect("bracketed v6"),
            ("2001:db8::1".to_string(), 3478)
        );
        assert_eq!(
            stun_host_port("2001:db8::1").expect("bare v6 keeps its colons"),
            ("2001:db8::1".to_string(), 3478)
        );
        assert_eq!(
            stun_host_port("  ").expect_err("empty").code,
            ErrorCode::ConfigInvalid
        );
        assert_eq!(
            stun_host_port("[2001:db8::1").expect_err("unbalanced").code,
            ErrorCode::ConfigInvalid
        );
    }

    #[test]
    fn punchability_compares_mapped_with_local() {
        let local: SocketAddr = "192.168.1.10:5000".parse().unwrap();
        assert!(mapped_address_is_punchable(
            "203.0.113.7:6000".parse().unwrap(),
            local
        ));
        assert!(!mapped_address_is_punchable(
            "192.168.1.10:5000".parse().unwrap(),
            local
        ));
    }

    #[test]
    fn report_json_carries_status_and_evidence() {
        let checks = vec![check("screen_recording", Status::Error)
            .with_evidence(vec!["CGPreflightScreenCaptureAccess() = false"])];
        let report = DoctorReport {
            version: "0.1.0".to_string(),
            platform: "macos-aarch64".to_string(),
            server: DEFAULT_SERVER.to_string(),
            stun: DEFAULT_STUN.to_string(),
            relay: Some("127.0.0.1:3479".to_string()),
            summary: Summary::from_checks(&checks),
            checks,
        };
        let json = serde_json::to_value(&report).expect("serialise");
        assert_eq!(json["checks"][0]["status"], "error");
        assert_eq!(json["summary"]["error"], 1);
        assert_eq!(json["summary"]["status"], "error");
        assert_eq!(
            json["checks"][0]["evidence"][0],
            "CGPreflightScreenCaptureAccess() = false"
        );
    }
}
