//! Candidate gathering and representation.
//!
//! A candidate is an address a peer might be reachable on:
//! * host: a local interface address (works on the same LAN),
//! * server-reflexive: the NAT mapping learned from STUN (works when the NAT is
//!   endpoint-independent),
//! * relay: the control plane's relay (last resort).
//!
//! The priority ordering is deliberate: direct LAN first, then STUN, then relay.

use crate::stun;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_proto::api::CandidateDto;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateKind {
    Host,
    ServerReflexive,
    Relay,
}

impl CandidateKind {
    pub fn as_str(self) -> &'static str {
        match self {
            CandidateKind::Host => "host",
            CandidateKind::ServerReflexive => "srflx",
            CandidateKind::Relay => "relay",
        }
    }

    pub fn priority(self) -> u32 {
        match self {
            CandidateKind::Host => 100,
            CandidateKind::ServerReflexive => 80,
            CandidateKind::Relay => 10,
        }
    }

    /// 解析线上的种类名（`host` / `srflx` / `relay`）。
    pub fn parse_name(value: &str) -> Option<Self> {
        match value {
            "host" => Some(CandidateKind::Host),
            "srflx" => Some(CandidateKind::ServerReflexive),
            "relay" => Some(CandidateKind::Relay),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    pub kind: CandidateKind,
    pub address: SocketAddr,
    pub priority: u32,
    pub related: Option<SocketAddr>,
}

impl Candidate {
    pub fn host(address: SocketAddr) -> Self {
        Self {
            kind: CandidateKind::Host,
            address,
            priority: CandidateKind::Host.priority(),
            related: None,
        }
    }

    pub fn server_reflexive(address: SocketAddr, base: SocketAddr) -> Self {
        Self {
            kind: CandidateKind::ServerReflexive,
            address,
            priority: CandidateKind::ServerReflexive.priority(),
            related: Some(base),
        }
    }

    pub fn relay(address: SocketAddr) -> Self {
        Self {
            kind: CandidateKind::Relay,
            address,
            priority: CandidateKind::Relay.priority(),
            related: None,
        }
    }

    pub fn to_dto(&self) -> CandidateDto {
        CandidateDto {
            kind: self.kind.as_str().to_string(),
            address: self.address.to_string(),
            priority: self.priority,
            protocol: "udp".to_string(),
            related: self.related.map(|a| a.to_string()),
        }
    }

    pub fn from_dto(dto: &CandidateDto) -> Result<Self> {
        let kind = CandidateKind::parse_name(&dto.kind).ok_or_else(|| {
            EasyRemoteError::new(
                ErrorCode::NetNoCandidatePair,
                format!("unknown candidate kind {}", dto.kind),
            )
        })?;
        let address: SocketAddr = dto.address.parse().map_err(|_| {
            EasyRemoteError::new(
                ErrorCode::NetNoCandidatePair,
                format!("bad candidate address {}", dto.address),
            )
        })?;
        let related = match &dto.related {
            Some(value) => Some(value.parse().map_err(|_| {
                EasyRemoteError::new(ErrorCode::NetNoCandidatePair, "bad related address")
            })?),
            None => None,
        };
        Ok(Self {
            kind,
            address,
            priority: dto.priority,
            related,
        })
    }
}

/// Enumerate usable local interface addresses (IPv4 + IPv6).
///
/// Filtering rules:
/// * no loopback, unspecified, multicast, link-local or IPv4 link-local (169.254/16)
///   addresses: they are never reachable by a remote peer;
/// * at most one IPv6 address per /64 prefix, because privacy extensions create a
///   new temporary address per hour and would otherwise flood the candidate list;
/// * the result is capped so a signalling message stays small.
pub fn local_addresses() -> Vec<IpAddr> {
    const MAX_CANDIDATES: usize = 8;
    let mut out: Vec<IpAddr> = Vec::new();
    let mut seen_v6_prefixes: std::collections::HashSet<[u8; 8]> = std::collections::HashSet::new();
    if let Ok(interfaces) = if_addrs::get_if_addrs() {
        for iface in interfaces {
            let ip = iface.ip();
            if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || is_link_local(ip) {
                continue;
            }
            if let IpAddr::V6(v6) = ip {
                let mut prefix = [0u8; 8];
                prefix.copy_from_slice(&v6.octets()[..8]);
                if !seen_v6_prefixes.insert(prefix) {
                    continue;
                }
            }
            out.push(ip);
        }
    }
    if out.is_empty() {
        if let Some(ip) = primary_address() {
            if !is_link_local(ip) {
                out.push(ip);
            }
        }
    }
    out.sort();
    out.dedup();
    out.truncate(MAX_CANDIDATES);
    out
}

fn is_link_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local(),
        IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) == 0xfe80,
    }
}

/// Best-effort primary local address (the one the OS would use for egress).
pub fn primary_address() -> Option<IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    // No packet is sent; connect() only selects a route.
    socket.connect("8.8.8.8:80").ok()?;
    socket
        .local_addr()
        .ok()
        .map(|a| a.ip())
        .filter(|ip| !ip.is_unspecified())
}

/// Gather host candidates for a bound UDP socket.
pub fn host_candidates(socket_addr: SocketAddr) -> Vec<Candidate> {
    let port = socket_addr.port();
    let mut out = Vec::new();
    if !socket_addr.ip().is_unspecified() {
        out.push(Candidate::host(socket_addr));
    } else {
        for ip in local_addresses() {
            out.push(Candidate::host(SocketAddr::new(ip, port)));
        }
    }
    out
}

/// Gather host + server-reflexive candidates.
///
/// The socket must already be bound; STUN is queried over it so the NAT mapping
/// is the one media will actually use.
pub async fn gather(
    socket: &tokio::net::UdpSocket,
    stun_servers: &[String],
    timeout: Duration,
) -> Result<Vec<Candidate>> {
    let local = socket.local_addr().map_err(|e| {
        EasyRemoteError::new(ErrorCode::NetNoCandidatePair, format!("local addr: {e}"))
    })?;
    let mut candidates = host_candidates(local);
    if !stun_servers.is_empty() {
        match stun::query_any(socket, stun_servers, timeout).await {
            Ok(result) => {
                if result.mapped.ip() != IpAddr::V4(Ipv4Addr::UNSPECIFIED) {
                    candidates.push(Candidate::server_reflexive(result.mapped, local));
                }
            }
            Err(err) => {
                // A failed STUN query is not fatal: LAN and relay paths remain.
                tracing::warn!(error = %err, "STUN gathering failed; continuing with host candidates");
            }
        }
    }
    candidates.sort_by(|a, b| b.priority.cmp(&a.priority).then(a.address.cmp(&b.address)));
    Ok(candidates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv6Addr;

    #[test]
    fn kind_priority_ordering() {
        assert!(CandidateKind::Host.priority() > CandidateKind::ServerReflexive.priority());
        assert!(CandidateKind::ServerReflexive.priority() > CandidateKind::Relay.priority());
    }

    #[test]
    fn dto_roundtrip() {
        let cand = Candidate::server_reflexive(
            "198.51.100.9:40000".parse().unwrap(),
            "192.168.1.20:40000".parse().unwrap(),
        );
        let dto = cand.to_dto();
        assert_eq!(dto.kind, "srflx");
        assert_eq!(dto.protocol, "udp");
        assert_eq!(Candidate::from_dto(&dto).unwrap(), cand);
    }

    #[test]
    fn dto_roundtrip_ipv6() {
        let cand = Candidate::host(SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 1234));
        let dto = cand.to_dto();
        assert_eq!(Candidate::from_dto(&dto).unwrap(), cand);
    }

    #[test]
    fn bad_dto_is_rejected() {
        let dto = CandidateDto {
            kind: "carrier-pigeon".into(),
            address: "1.2.3.4:5".into(),
            priority: 1,
            protocol: "udp".into(),
            related: None,
        };
        assert!(Candidate::from_dto(&dto).is_err());

        let dto = CandidateDto {
            kind: "host".into(),
            address: "not-an-address".into(),
            priority: 1,
            protocol: "udp".into(),
            related: None,
        };
        assert!(Candidate::from_dto(&dto).is_err());
    }

    #[test]
    fn host_candidates_for_bound_socket() {
        let addr: SocketAddr = "127.0.0.1:5555".parse().unwrap();
        let candidates = host_candidates(addr);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].address, addr);
        assert_eq!(candidates[0].kind, CandidateKind::Host);
    }

    #[test]
    fn local_addresses_are_unicast() {
        let addresses = local_addresses();
        assert!(addresses.len() <= 8, "candidate list must stay small");
        for ip in addresses {
            assert!(!ip.is_loopback(), "loopback must not be advertised");
            assert!(!ip.is_multicast());
            assert!(!is_link_local(ip), "link-local must not be advertised");
        }
    }

    #[test]
    fn link_local_detection() {
        assert!(is_link_local("fe80::1".parse().unwrap()));
        assert!(is_link_local("169.254.1.1".parse().unwrap()));
        assert!(!is_link_local("2001:db8::1".parse().unwrap()));
        assert!(!is_link_local("192.168.1.1".parse().unwrap()));
    }

    #[tokio::test]
    async fn gather_includes_host_and_srflx() {
        let server = stun::test_server::spawn(None).await;
        let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let local = socket.local_addr().unwrap();
        let candidates = gather(
            &socket,
            &[format!("{}", server.addr)],
            Duration::from_millis(500),
        )
        .await
        .unwrap();
        assert!(candidates
            .iter()
            .any(|c| c.kind == CandidateKind::Host && c.address == local));
        assert!(candidates
            .iter()
            .any(|c| c.kind == CandidateKind::ServerReflexive && c.address == local));
        // Priority order: host first.
        assert_eq!(candidates[0].kind, CandidateKind::Host);
    }

    #[tokio::test]
    async fn gather_survives_stun_failure() {
        let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let silent = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let dead = silent.local_addr().unwrap();
        let candidates = gather(&socket, &[format!("{dead}")], Duration::from_millis(30))
            .await
            .unwrap();
        assert!(candidates.iter().all(|c| c.kind == CandidateKind::Host));
        assert!(!candidates.is_empty());
    }
}
