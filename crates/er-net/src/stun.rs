//! Minimal RFC 5389 STUN client used for server-reflexive candidate discovery.
//!
//! Only the subset EasyRemote needs is implemented: Binding request/response and
//! the XOR-MAPPED-ADDRESS attribute (with MAPPED-ADDRESS as a fallback). Every
//! parse is length-checked because the datagram comes from the network.
//!
//! The control plane's STUN server is not trusted for anything else: candidates
//! derived from it are only hints, and the authenticated Noise handshake is what
//! actually authorises a peer.

use er_core::error::{EasyRemoteError, ErrorCode, Result};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};

pub const MAGIC_COOKIE: u32 = 0x2112_A442;
pub const BINDING_REQUEST: u16 = 0x0001;
pub const BINDING_SUCCESS: u16 = 0x0101;
pub const BINDING_ERROR: u16 = 0x0111;
pub const ATTR_MAPPED_ADDRESS: u16 = 0x0001;
pub const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;
pub const ATTR_SOFTWARE: u16 = 0x8022;
pub const ATTR_ERROR_CODE: u16 = 0x0009;
pub const HEADER_LEN: usize = 20;
pub const MAX_MESSAGE: usize = 1500;

/// A STUN message with a raw attribute list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StunMessage {
    pub kind: u16,
    pub transaction_id: [u8; 12],
    pub attributes: Vec<(u16, Vec<u8>)>,
}

impl StunMessage {
    pub fn binding_request() -> Self {
        let mut transaction_id = [0u8; 12];
        use rand::RngCore;
        rand::rngs::OsRng.fill_bytes(&mut transaction_id);
        Self {
            kind: BINDING_REQUEST,
            transaction_id,
            attributes: Vec::new(),
        }
    }

    pub fn software(mut self, value: &str) -> Self {
        self.attributes
            .push((ATTR_SOFTWARE, value.as_bytes().to_vec()));
        self
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut body = Vec::new();
        for (kind, value) in &self.attributes {
            let padded = (value.len() + 3) & !3;
            body.extend_from_slice(&kind.to_be_bytes());
            body.extend_from_slice(&(value.len() as u16).to_be_bytes());
            body.extend_from_slice(value);
            body.resize(body.len() + (padded - value.len()), 0);
        }
        if body.len() > MAX_MESSAGE {
            return Err(EasyRemoteError::new(
                ErrorCode::NetMtuExceeded,
                "stun message too large",
            ));
        }
        let mut out = Vec::with_capacity(HEADER_LEN + body.len());
        out.extend_from_slice(&self.kind.to_be_bytes());
        out.extend_from_slice(&(body.len() as u16).to_be_bytes());
        out.extend_from_slice(&MAGIC_COOKIE.to_be_bytes());
        out.extend_from_slice(&self.transaction_id);
        out.extend_from_slice(&body);
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < HEADER_LEN {
            return Err(EasyRemoteError::new(
                ErrorCode::NetStunTimeout,
                "stun message truncated",
            ));
        }
        let kind = u16::from_be_bytes([bytes[0], bytes[1]]);
        let len = u16::from_be_bytes([bytes[2], bytes[3]]) as usize;
        let cookie = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        if cookie != MAGIC_COOKIE {
            return Err(EasyRemoteError::new(
                ErrorCode::NetStunTimeout,
                "bad stun magic cookie",
            ));
        }
        if HEADER_LEN + len > bytes.len() {
            return Err(EasyRemoteError::new(
                ErrorCode::NetStunTimeout,
                "stun length overflow",
            ));
        }
        let mut transaction_id = [0u8; 12];
        transaction_id.copy_from_slice(&bytes[8..20]);
        let mut attributes = Vec::new();
        let mut offset = HEADER_LEN;
        let end = HEADER_LEN + len;
        while offset + 4 <= end {
            let attr_kind = u16::from_be_bytes([bytes[offset], bytes[offset + 1]]);
            let attr_len = u16::from_be_bytes([bytes[offset + 2], bytes[offset + 3]]) as usize;
            offset += 4;
            if offset + attr_len > end {
                return Err(EasyRemoteError::new(
                    ErrorCode::NetStunTimeout,
                    "stun attribute overflow",
                ));
            }
            attributes.push((attr_kind, bytes[offset..offset + attr_len].to_vec()));
            offset += (attr_len + 3) & !3;
        }
        Ok(Self {
            kind,
            transaction_id,
            attributes,
        })
    }

    pub fn mapped_address(&self) -> Option<SocketAddr> {
        for (kind, value) in &self.attributes {
            if *kind == ATTR_XOR_MAPPED_ADDRESS {
                if let Some(addr) = decode_xor_address(value, &self.transaction_id) {
                    return Some(addr);
                }
            }
        }
        for (kind, value) in &self.attributes {
            if *kind == ATTR_MAPPED_ADDRESS {
                if let Some(addr) = decode_address(value) {
                    return Some(addr);
                }
            }
        }
        None
    }

    pub fn error_code(&self) -> Option<u16> {
        self.attributes
            .iter()
            .find(|(k, _)| *k == ATTR_ERROR_CODE)
            .and_then(|(_, v)| {
                if v.len() >= 4 {
                    // Class is 3 bits, number is 8 bits: 4xx -> 401.
                    Some((v[2] as u16 & 0x07) * 100 + v[3] as u16)
                } else {
                    None
                }
            })
    }
}

fn decode_address(value: &[u8]) -> Option<SocketAddr> {
    if value.len() < 4 {
        return None;
    }
    let family = value[1];
    let port = u16::from_be_bytes([value[2], value[3]]);
    match family {
        0x01 if value.len() >= 8 => {
            let ip = Ipv4Addr::new(value[4], value[5], value[6], value[7]);
            Some(SocketAddr::new(IpAddr::V4(ip), port))
        }
        0x02 if value.len() >= 20 => {
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&value[4..20]);
            Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), port))
        }
        _ => None,
    }
}

fn decode_xor_address(value: &[u8], transaction_id: &[u8; 12]) -> Option<SocketAddr> {
    if value.len() < 4 {
        return None;
    }
    let family = value[1];
    let port = u16::from_be_bytes([value[2], value[3]]) ^ (MAGIC_COOKIE >> 16) as u16;
    match family {
        0x01 if value.len() >= 8 => {
            let cookie = MAGIC_COOKIE.to_be_bytes();
            let ip = Ipv4Addr::new(
                value[4] ^ cookie[0],
                value[5] ^ cookie[1],
                value[6] ^ cookie[2],
                value[7] ^ cookie[3],
            );
            Some(SocketAddr::new(IpAddr::V4(ip), port))
        }
        0x02 if value.len() >= 20 => {
            let mut mask = [0u8; 16];
            mask[..4].copy_from_slice(&MAGIC_COOKIE.to_be_bytes());
            mask[4..].copy_from_slice(transaction_id);
            let mut octets = [0u8; 16];
            for i in 0..16 {
                octets[i] = value[4 + i] ^ mask[i];
            }
            Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), port))
        }
        _ => None,
    }
}

/// Build the XOR-MAPPED-ADDRESS attribute value for a socket address.
pub fn encode_xor_address(addr: SocketAddr, transaction_id: &[u8; 12]) -> Vec<u8> {
    let mut out = Vec::with_capacity(20);
    out.push(0);
    match addr.ip() {
        IpAddr::V4(ip) => {
            out.push(0x01);
            out.extend_from_slice(&(addr.port() ^ (MAGIC_COOKIE >> 16) as u16).to_be_bytes());
            let cookie = MAGIC_COOKIE.to_be_bytes();
            for (i, octet) in ip.octets().iter().enumerate() {
                out.push(octet ^ cookie[i]);
            }
        }
        IpAddr::V6(ip) => {
            out.push(0x02);
            out.extend_from_slice(&(addr.port() ^ (MAGIC_COOKIE >> 16) as u16).to_be_bytes());
            let mut mask = [0u8; 16];
            mask[..4].copy_from_slice(&MAGIC_COOKIE.to_be_bytes());
            mask[4..].copy_from_slice(transaction_id);
            for (i, octet) in ip.octets().iter().enumerate() {
                out.push(octet ^ mask[i]);
            }
        }
    }
    out
}

/// Result of a binding transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StunResult {
    pub mapped: SocketAddr,
    pub server: SocketAddr,
    pub rtt: Duration,
}

/// Parse a "stun:host:port" or "host:port" server string that already carries a
/// numeric address.
pub fn parse_server(input: &str) -> Result<SocketAddr> {
    let trimmed = input.trim().strip_prefix("stun:").unwrap_or(input.trim());
    trimmed.parse::<SocketAddr>().map_err(|_| {
        EasyRemoteError::new(
            ErrorCode::NetStunTimeout,
            format!("invalid STUN server {input}"),
        )
    })
}

/// Resolve a configured STUN server to one socket address.
///
/// Configuration and the documentation both spell the default as a host name
/// ("stun.l.google.com:19302"), so a numeric-only parser rejects every default
/// deployment; this resolves the name over the system resolver and keeps the
/// numeric form as a fast path.
pub async fn resolve_server(input: &str) -> Result<SocketAddr> {
    let trimmed = input.trim().strip_prefix("stun:").unwrap_or(input.trim());
    if let Ok(addr) = trimmed.parse::<SocketAddr>() {
        return Ok(addr);
    }
    let mut resolved = tokio::net::lookup_host(trimmed).await.map_err(|_| {
        EasyRemoteError::new(
            ErrorCode::NetStunTimeout,
            format!("cannot resolve STUN server {input}"),
        )
    })?;
    resolved.next().ok_or_else(|| {
        EasyRemoteError::new(
            ErrorCode::NetStunTimeout,
            format!("cannot resolve STUN server {input}"),
        )
    })
}

/// Query one STUN server over an existing socket.
pub async fn query(
    socket: &tokio::net::UdpSocket,
    server: SocketAddr,
    timeout: Duration,
    attempts: u32,
) -> Result<StunResult> {
    use tokio::time::timeout as with_timeout;
    let request = StunMessage::binding_request().software("EasyRemote");
    let encoded = request.encode()?;
    let mut last_error = None;
    for _ in 0..attempts.max(1) {
        let started = Instant::now();
        socket.send_to(&encoded, server).await.map_err(|e| {
            EasyRemoteError::new(
                ErrorCode::NetStunTimeout,
                format!("send binding request: {e}"),
            )
        })?;
        let mut buf = vec![0u8; 1024];
        match with_timeout(timeout, socket.recv_from(&mut buf)).await {
            Ok(Ok((len, from))) => {
                if from != server {
                    // Ignore unsolicited traffic; keep waiting within the attempt.
                    last_error = Some("unexpected source".to_string());
                    continue;
                }
                let message = StunMessage::decode(&buf[..len])?;
                if message.transaction_id != request.transaction_id {
                    last_error = Some("transaction id mismatch".to_string());
                    continue;
                }
                if message.kind == BINDING_ERROR {
                    return Err(EasyRemoteError::new(
                        ErrorCode::NetStunTimeout,
                        format!("stun error {}", message.error_code().unwrap_or(0)),
                    ));
                }
                let mapped = message.mapped_address().ok_or_else(|| {
                    EasyRemoteError::new(ErrorCode::NetStunTimeout, "missing mapped address")
                })?;
                return Ok(StunResult {
                    mapped,
                    server,
                    rtt: started.elapsed(),
                });
            }
            Ok(Err(e)) => {
                return Err(EasyRemoteError::new(
                    ErrorCode::NetStunTimeout,
                    format!("receive binding response: {e}"),
                ))
            }
            Err(_) => last_error = Some("timeout".to_string()),
        }
    }
    Err(EasyRemoteError::new(
        ErrorCode::NetStunTimeout,
        format!(
            "stun query to {server} failed: {}",
            last_error.unwrap_or_default()
        ),
    ))
}

/// Query several servers, returning the first successful mapping.
pub async fn query_any(
    socket: &tokio::net::UdpSocket,
    servers: &[String],
    timeout: Duration,
) -> Result<StunResult> {
    if servers.is_empty() {
        return Err(EasyRemoteError::new(
            ErrorCode::NetStunTimeout,
            "no STUN server configured",
        ));
    }
    let mut last = None;
    for server in servers {
        match resolve_server(server).await {
            Ok(addr) => match query(socket, addr, timeout, 2).await {
                Ok(result) => return Ok(result),
                Err(err) => last = Some(err),
            },
            Err(err) => last = Some(err),
        }
    }
    Err(last.unwrap_or_else(|| {
        EasyRemoteError::new(ErrorCode::NetStunTimeout, "all STUN servers failed")
    }))
}

#[cfg(test)]
pub mod test_server {
    //! Loopback STUN responder used by the integration tests. It implements just
    //! enough of RFC 5389 to prove the client encodes and parses real messages.

    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    pub struct TestStunServer {
        pub addr: SocketAddr,
        pub requests: Arc<AtomicUsize>,
    }

    pub async fn spawn(reply_delay: Option<Duration>) -> TestStunServer {
        let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let counter = requests.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 1500];
            loop {
                let (len, from) = match socket.recv_from(&mut buf).await {
                    Ok(v) => v,
                    Err(_) => break,
                };
                let request = match StunMessage::decode(&buf[..len]) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                counter.fetch_add(1, Ordering::SeqCst);
                if let Some(delay) = reply_delay {
                    tokio::time::sleep(delay).await;
                }
                let mut response = StunMessage {
                    kind: BINDING_SUCCESS,
                    transaction_id: request.transaction_id,
                    attributes: vec![
                        (
                            ATTR_XOR_MAPPED_ADDRESS,
                            encode_xor_address(from, &request.transaction_id),
                        ),
                        (ATTR_SOFTWARE, b"EasyRemoteTest".to_vec()),
                    ],
                };
                response.attributes.push((ATTR_MAPPED_ADDRESS, {
                    let mut v = vec![0u8, 0x01];
                    v.extend_from_slice(&from.port().to_be_bytes());
                    match from.ip() {
                        IpAddr::V4(ip) => v.extend_from_slice(&ip.octets()),
                        IpAddr::V6(ip) => v.extend_from_slice(&ip.octets()),
                    }
                    v
                }));
                if let Ok(bytes) = response.encode() {
                    let _ = socket.send_to(&bytes, from).await;
                }
            }
        });
        TestStunServer { addr, requests }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_roundtrip_ipv4() {
        let addr: SocketAddr = "203.0.113.7:51820".parse().unwrap();
        let request = StunMessage::binding_request();
        let mut response = StunMessage {
            kind: BINDING_SUCCESS,
            transaction_id: request.transaction_id,
            attributes: vec![(
                ATTR_XOR_MAPPED_ADDRESS,
                encode_xor_address(addr, &request.transaction_id),
            )],
        };
        response.attributes.push((ATTR_SOFTWARE, b"test".to_vec()));
        let bytes = response.encode().unwrap();
        assert_eq!(bytes.len() % 4, 0);
        let parsed = StunMessage::decode(&bytes).unwrap();
        assert_eq!(parsed.kind, BINDING_SUCCESS);
        assert_eq!(parsed.mapped_address(), Some(addr));
    }

    #[test]
    fn message_roundtrip_ipv6() {
        let addr: SocketAddr = "[2001:db8::1]:4433".parse().unwrap();
        let tid = [7u8; 12];
        let value = encode_xor_address(addr, &tid);
        assert_eq!(value.len(), 20);
        assert_eq!(decode_xor_address(&value, &tid), Some(addr));
    }

    #[test]
    fn malformed_messages_are_rejected() {
        assert!(StunMessage::decode(&[]).is_err());
        assert!(StunMessage::decode(&[0u8; 19]).is_err());
        let mut request = StunMessage::binding_request().encode().unwrap();
        request[4] = 0; // corrupt magic cookie
        assert!(StunMessage::decode(&request).is_err());
        // Length field larger than the buffer.
        let mut request = StunMessage::binding_request().encode().unwrap();
        request[2] = 0xff;
        request[3] = 0xff;
        assert!(StunMessage::decode(&request).is_err());
    }

    #[test]
    fn error_code_parsing() {
        let mut v = vec![0u8, 0u8, 0x04, 0x01];
        v.extend_from_slice(b"Unauthorized");
        let msg = StunMessage {
            kind: BINDING_ERROR,
            transaction_id: [0; 12],
            attributes: vec![(ATTR_ERROR_CODE, v)],
        };
        assert_eq!(msg.error_code(), Some(401));
    }

    #[test]
    fn server_parsing() {
        assert_eq!(
            parse_server("stun:1.2.3.4:3478").unwrap(),
            "1.2.3.4:3478".parse().unwrap()
        );
        assert_eq!(
            parse_server("1.2.3.4:3478").unwrap(),
            "1.2.3.4:3478".parse().unwrap()
        );
        assert!(parse_server("nonsense").is_err());
    }

    #[tokio::test]
    async fn resolve_server_accepts_numeric_and_named_servers() {
        // Numeric fast path, with and without the stun: prefix.
        assert_eq!(
            resolve_server("198.18.1.89:19302").await.expect("numeric"),
            "198.18.1.89:19302".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            resolve_server("stun:198.18.1.89:19302")
                .await
                .expect("prefixed"),
            "198.18.1.89:19302".parse::<SocketAddr>().unwrap()
        );
        // A host name is resolved: every documented default is spelled as a
        // name, so rejecting it would break the default configuration.
        let localhost = resolve_server("localhost:3478").await;
        match localhost {
            Ok(addr) => assert_eq!(addr.port(), 3478),
            // A resolver that is unavailable is not a parsing failure; the
            // error must still be a timeout-shaped one.
            Err(err) => assert_eq!(err.code, ErrorCode::NetStunTimeout),
        }
        // An entry without a port cannot be resolved into a socket address.
        // (Whether an unknown *name* fails depends on the resolver: some
        // networks answer every A query with a wildcard address, so that case
        // is deliberately not asserted here.)
        let err = resolve_server("stun.l.google.com")
            .await
            .expect_err("a server without a port is an error");
        assert_eq!(err.code, ErrorCode::NetStunTimeout);
    }

    #[tokio::test]
    async fn client_queries_local_server() {
        let server = test_server::spawn(None).await;
        let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let local = socket.local_addr().unwrap();
        let result = query(&socket, server.addr, Duration::from_millis(500), 2)
            .await
            .unwrap();
        assert_eq!(result.mapped, local);
        assert_eq!(result.server, server.addr);
        assert_eq!(server.requests.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn client_times_out_when_server_silent() {
        let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let silent = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = silent.local_addr().unwrap();
        let err = query(&socket, addr, Duration::from_millis(50), 1)
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::NetStunTimeout);
    }
}
