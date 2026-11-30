//! **legacy**：relay 客户端，只被 `er-agent` 使用（ADR-0015 / N22）。
//!
//! 产品中继是 `er-server/src/relay.rs`：控制面分配槽位、客户端拿建连参数。
//! 这里的实现随 legacy 一起保留，不再扩展。
//! Relay client.
//!
//! The relay forwards opaque datagrams between two peers that cannot reach each
//! other. Its wire header is:
//!
//! | offset | size | field                             |
//! |--------|------|-----------------------------------|
//! | 0      | 4    | allocation tag (big endian)       |
//! | 4      | 1    | sender slot (0 or 1)              |
//! | 5      | n    | payload (already AEAD encrypted)  |
//!
//! The relay cannot decrypt the payload: media keys are derived from the peer
//! handshake and never leave the two endpoints. A compromised relay therefore
//! learns only sizes, timing and the 32-bit allocation tag.

use er_core::error::{EasyRemoteError, ErrorCode, Result};
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::UdpSocket;

pub const RELAY_HEADER_LEN: usize = 5;

/// Slot assignment inside a relay allocation. The server binds the first source
/// address that speaks on a tag to a slot, so both ends must agree on which slot
/// is the host. The server uses the same numbering (SLOT_HOST = 0).
pub mod slot {
    pub const HOST: u8 = 0;
    pub const CONTROLLER: u8 = 1;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelayHeader {
    pub tag: u32,
    pub from: u8,
}

pub fn encode_datagram(header: RelayHeader, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(RELAY_HEADER_LEN + payload.len());
    out.extend_from_slice(&header.tag.to_be_bytes());
    out.push(header.from);
    out.extend_from_slice(payload);
    out
}

pub fn decode_datagram(bytes: &[u8]) -> Result<(RelayHeader, &[u8])> {
    if bytes.len() < RELAY_HEADER_LEN {
        return Err(EasyRemoteError::new(
            ErrorCode::NetRelayRejected,
            "relay datagram truncated",
        ));
    }
    let tag = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let from = bytes[4];
    if from > 1 {
        return Err(EasyRemoteError::new(
            ErrorCode::NetRelayRejected,
            "invalid relay slot",
        ));
    }
    Ok((RelayHeader { tag, from }, &bytes[RELAY_HEADER_LEN..]))
}

/// Client side of a relay allocation.
#[derive(Clone)]
pub struct RelayClient {
    socket: Arc<UdpSocket>,
    endpoint: SocketAddr,
    tag: u32,
    /// 0 for the host, 1 for the controller (see module slot).
    local_slot: u8,
}

impl std::fmt::Debug for RelayClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelayClient")
            .field("endpoint", &self.endpoint)
            .field("slot", &self.local_slot)
            .finish_non_exhaustive()
    }
}

impl RelayClient {
    pub fn new(socket: Arc<UdpSocket>, endpoint: SocketAddr, tag: u32, local_slot: u8) -> Self {
        Self {
            socket,
            endpoint,
            tag,
            local_slot,
        }
    }

    /// Parse the tag out of the relay token (see the server allocation).
    pub fn parse_endpoint(value: &str) -> Result<SocketAddr> {
        value.parse().map_err(|_| {
            EasyRemoteError::new(
                ErrorCode::NetRelayUnavailable,
                format!("invalid relay endpoint {value}"),
            )
        })
    }

    pub async fn send(&self, payload: &[u8]) -> Result<usize> {
        let datagram = encode_datagram(
            RelayHeader {
                tag: self.tag,
                from: self.local_slot,
            },
            payload,
        );
        self.socket
            .send_to(&datagram, self.endpoint)
            .await
            .map_err(|e| {
                EasyRemoteError::new(ErrorCode::NetRelayUnavailable, format!("relay send: {e}"))
            })
    }

    /// Receive the next payload forwarded by the relay.
    pub async fn recv(&self, buf: &mut [u8]) -> Result<usize> {
        let (len, from) = self.socket.recv_from(buf).await.map_err(|e| {
            EasyRemoteError::new(ErrorCode::NetRelayUnavailable, format!("relay recv: {e}"))
        })?;
        if from != self.endpoint {
            return Err(EasyRemoteError::new(
                ErrorCode::NetRelayRejected,
                "datagram did not originate from the relay",
            ));
        }
        let (header, payload) = decode_datagram(&buf[..len])?;
        if header.tag != self.tag {
            return Err(EasyRemoteError::new(
                ErrorCode::NetRelayRejected,
                "relay tag mismatch",
            ));
        }
        if header.from == self.local_slot {
            return Err(EasyRemoteError::new(
                ErrorCode::NetRelayRejected,
                "relay echoed our own datagram",
            ));
        }
        let n = payload.len();
        buf.copy_within(RELAY_HEADER_LEN..len, 0);
        Ok(n)
    }

    pub fn endpoint(&self) -> SocketAddr {
        self.endpoint
    }

    pub fn tag(&self) -> u32 {
        self.tag
    }
}

#[cfg(test)]
pub mod test_relay {
    //! In-process relay used by integration tests: it pairs the first two source
    //! addresses that speak on a tag and forwards between them.

    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    pub struct TestRelay {
        pub addr: SocketAddr,
        pub forwarded: Arc<Mutex<u64>>,
        pub dropped: Arc<Mutex<u64>>,
    }

    pub async fn spawn() -> TestRelay {
        let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let addr = socket.local_addr().unwrap();
        let forwarded = Arc::new(Mutex::new(0u64));
        let dropped = Arc::new(Mutex::new(0u64));
        let fwd = forwarded.clone();
        let dropc = dropped.clone();
        tokio::spawn(async move {
            // tag -> slot -> address
            let mut table: HashMap<u32, [Option<SocketAddr>; 2]> = HashMap::new();
            let mut buf = vec![0u8; 4096];
            loop {
                let (len, from) = match socket.recv_from(&mut buf).await {
                    Ok(v) => v,
                    Err(_) => break,
                };
                let (header, payload) = match decode_datagram(&buf[..len]) {
                    Ok(v) => v,
                    Err(_) => {
                        *dropc.lock().unwrap() += 1;
                        continue;
                    }
                };
                let entry = table.entry(header.tag).or_insert([None, None]);
                let slot = header.from as usize;
                if slot > 1 {
                    *dropc.lock().unwrap() += 1;
                    continue;
                }
                entry[slot] = Some(from);
                if let Some(peer) = entry[1 - slot] {
                    let out = encode_datagram(
                        RelayHeader {
                            tag: header.tag,
                            from: header.from,
                        },
                        payload,
                    );
                    let _ = socket.send_to(&out, peer).await;
                    *fwd.lock().unwrap() += 1;
                } else {
                    *dropc.lock().unwrap() += 1;
                }
            }
        });
        TestRelay {
            addr,
            forwarded,
            dropped,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn datagram_roundtrip() {
        let payload = b"ciphertext-bytes";
        let encoded = encode_datagram(
            RelayHeader {
                tag: 0xdead_beef,
                from: 1,
            },
            payload,
        );
        let (header, rest) = decode_datagram(&encoded).unwrap();
        assert_eq!(header.tag, 0xdead_beef);
        assert_eq!(header.from, 1);
        assert_eq!(rest, payload);
    }

    #[test]
    fn rejects_short_and_bad_slot() {
        assert!(decode_datagram(&[0, 0, 0, 1]).is_err());
        let mut encoded = encode_datagram(RelayHeader { tag: 1, from: 0 }, b"x");
        encoded[4] = 9;
        assert!(decode_datagram(&encoded).is_err());
    }

    #[tokio::test]
    async fn two_clients_exchange_through_relay() {
        let relay = test_relay::spawn().await;
        let a = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let b = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let client_a = RelayClient::new(a.clone(), relay.addr, 42, 0);
        let client_b = RelayClient::new(b.clone(), relay.addr, 42, 1);

        // The relay only forwards once both slots have spoken, so the first
        // datagram from each side is expected to be dropped.
        client_a.send(b"from-a").await.unwrap();
        client_b.send(b"from-b").await.unwrap();
        // Now that both slots exist, a's next datagram is forwarded to b.
        client_a.send(b"from-a-again").await.unwrap();

        let mut buf = vec![0u8; 1024];
        let n = tokio::time::timeout(Duration::from_secs(2), client_a.recv(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buf[..n], b"from-b");

        let n = tokio::time::timeout(Duration::from_secs(2), client_b.recv(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buf[..n], b"from-a-again");
    }

    #[tokio::test]
    async fn client_ignores_foreign_senders() {
        let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let fake_relay = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let attacker = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let client = RelayClient::new(socket.clone(), fake_relay.local_addr().unwrap(), 7, 0);
        attacker
            .send_to(
                &encode_datagram(RelayHeader { tag: 7, from: 1 }, b"spoof"),
                socket.local_addr().unwrap(),
            )
            .await
            .unwrap();
        let mut buf = vec![0u8; 256];
        let err = tokio::time::timeout(Duration::from_secs(1), client.recv(&mut buf))
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::NetRelayRejected);
    }
}
