//! 网络可达性与控制面探针（从 `doctor.rs` 拆出）。
//!
//! 这里做的是「打一次真实网络请求，再把结果翻译成 Check」——
//! 与纯逻辑的判定函数（`evaluate_*`）放在一起，方便对着协议读。

use super::*;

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

pub(super) async fn stun_check(options: &Options) -> Check {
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
        ("ok", other) => (Status::Warn, format!("控制面在线但数据库状态为 {other}")),
        (other, db) => (
            Status::Warn,
            format!("控制面状态为 {other}（database={db}）"),
        ),
    }
}

pub(super) async fn control_plane_check(options: &Options) -> Check {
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
        RelayProbeOutcome::Failed(reason) => {
            (Status::Error, format!("探测发送/接收失败：{reason}"))
        }
        RelayProbeOutcome::TimedOut { elapsed_ms } => {
            (Status::Warn, format!("已发探针，{elapsed_ms} ms 内无回包"))
        }
    }
}

pub(super) async fn relay_check(options: &Options) -> Check {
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
        Err(err) if err.kind() == std::io::ErrorKind::ConnectionRefused => {
            RelayProbeOutcome::Refused
        }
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
