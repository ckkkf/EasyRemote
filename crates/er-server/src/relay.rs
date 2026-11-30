//! 产品中继（ADR-0015 / N22：与 `er-net::relay` 二选一时保留**这一个**）。
//!
//! UDP relay.
//!
//! Wire format of every datagram:
//!
//! | offset | size | field                          |
//! |--------|------|--------------------------------|
//! | 0      | 4    | allocation tag (u32, big endian)|
//! | 4      | 1    | sender slot (0 host, 1 controller)|
//! | 5      | n    | opaque payload                 |
//!
//! The relay never inspects or decrypts the payload; end-to-end AEAD between
//! the peers is the only confidentiality boundary. A slot address is bound on
//! the first datagram that claims it and is rejected afterwards if it changes,
//! which limits off-path injection to the brief pre-binding window.

use crate::ticket;
use crate::util::now_ms;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::SessionId;
use er_proto::api::RelayAllocation;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::task::JoinHandle;

/// Bytes before the relay payload.
pub const RELAY_HEADER_LEN: usize = 5;
/// Slot identifier of the host (the device being controlled).
pub const SLOT_HOST: u8 = 0;
/// Slot identifier of the controller.
pub const SLOT_CONTROLLER: u8 = 1;
/// Maximum datagram accepted from the network.
pub const MAX_RELAY_DATAGRAM: usize = 65_535;

/// Relay runtime configuration.
#[derive(Debug, Clone)]
pub struct RelayConfig {
    pub bind: SocketAddr,
    /// Endpoint advertised in RelayAllocation; derived from the bound socket
    /// when empty.
    pub endpoint: String,
    pub allocation_ttl: Duration,
    pub cleanup_interval: Duration,
    pub max_kbps: u32,
}

impl RelayConfig {
    pub fn with_bind(bind: SocketAddr) -> Self {
        Self {
            bind,
            endpoint: String::new(),
            allocation_ttl: Duration::from_secs(1800),
            cleanup_interval: Duration::from_secs(30),
            max_kbps: 0,
        }
    }
}

/// Counters exposed for tests and operations dashboards.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RelayStatsSnapshot {
    pub forwarded: u64,
    pub bytes_forwarded: u64,
    pub dropped_unknown_tag: u64,
    pub dropped_expired: u64,
    pub dropped_unpaired: u64,
    pub dropped_spoofed: u64,
    pub dropped_malformed: u64,
    pub send_errors: u64,
}

#[derive(Debug, Default)]
struct RelayStats {
    forwarded: AtomicU64,
    bytes_forwarded: AtomicU64,
    dropped_unknown_tag: AtomicU64,
    dropped_expired: AtomicU64,
    dropped_unpaired: AtomicU64,
    dropped_spoofed: AtomicU64,
    dropped_malformed: AtomicU64,
    send_errors: AtomicU64,
}

impl RelayStats {
    fn snapshot(&self) -> RelayStatsSnapshot {
        RelayStatsSnapshot {
            forwarded: self.forwarded.load(Ordering::Relaxed),
            bytes_forwarded: self.bytes_forwarded.load(Ordering::Relaxed),
            dropped_unknown_tag: self.dropped_unknown_tag.load(Ordering::Relaxed),
            dropped_expired: self.dropped_expired.load(Ordering::Relaxed),
            dropped_unpaired: self.dropped_unpaired.load(Ordering::Relaxed),
            dropped_spoofed: self.dropped_spoofed.load(Ordering::Relaxed),
            dropped_malformed: self.dropped_malformed.load(Ordering::Relaxed),
            send_errors: self.send_errors.load(Ordering::Relaxed),
        }
    }
}

/// Lease metadata returned to tests and diagnostics endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelayLeaseInfo {
    pub tag: u32,
    pub expires_at: i64,
    pub host_bound: bool,
    pub controller_bound: bool,
}

struct Allocation {
    session_id: SessionId,
    slots: [Option<SocketAddr>; 2],
    expires_at: i64,
}

/// The relay socket and its allocation table.
pub struct RelayService {
    socket: Arc<UdpSocket>,
    allocations: Mutex<HashMap<u32, Allocation>>,
    config: RelayConfig,
    secret: Vec<u8>,
    stats: RelayStats,
}

impl RelayService {
    /// Bind the UDP socket and prepare the allocation table.
    pub async fn bind(config: RelayConfig, secret: Vec<u8>) -> Result<Arc<Self>> {
        let socket = UdpSocket::bind(config.bind).await.map_err(|err| {
            EasyRemoteError::new(ErrorCode::NetRelayUnavailable, "cannot bind relay socket")
                .with_detail(format!("{}: {err}", config.bind))
        })?;
        let local = socket.local_addr().map_err(|err| {
            EasyRemoteError::new(ErrorCode::NetRelayUnavailable, "cannot read relay address")
                .with_detail(err.to_string())
        })?;
        let endpoint = if config.endpoint.trim().is_empty() {
            advertised_endpoint(local)
        } else {
            config.endpoint.clone()
        };
        let config = RelayConfig { endpoint, ..config };
        tracing::info!(bind = %local, endpoint = %config.endpoint, "relay socket bound");
        Ok(Arc::new(Self {
            socket: Arc::new(socket),
            allocations: Mutex::new(HashMap::new()),
            config,
            secret,
            stats: RelayStats::default(),
        }))
    }

    /// Bound socket address.
    pub fn local_addr(&self) -> Result<SocketAddr> {
        self.socket.local_addr().map_err(|err| {
            EasyRemoteError::new(ErrorCode::InternalError, "cannot read relay address")
                .with_detail(err.to_string())
        })
    }

    pub fn endpoint(&self) -> &str {
        &self.config.endpoint
    }

    pub fn stats(&self) -> RelayStatsSnapshot {
        self.stats.snapshot()
    }

    /// Number of live allocations.
    pub fn allocation_count(&self) -> usize {
        self.allocations
            .lock()
            .map(|guard| guard.len())
            .unwrap_or(0)
    }

    fn lock_allocations(&self) -> Result<MutexGuard<'_, HashMap<u32, Allocation>>> {
        self.allocations.lock().map_err(|_| {
            EasyRemoteError::new(ErrorCode::InternalError, "relay allocation table poisoned")
        })
    }

    /// Allocate (or rotate) a tag for a session and return its credential.
    pub fn allocate(&self, session_id: SessionId, now: i64) -> Result<RelayAllocation> {
        let ttl_ms = i64::try_from(self.config.allocation_ttl.as_millis()).unwrap_or(i64::MAX);
        let expires_at = now.saturating_add(ttl_ms);
        let mut guard = self.lock_allocations()?;
        guard.retain(|_, allocation| {
            allocation.expires_at > now && allocation.session_id != session_id
        });
        let tag = loop {
            let candidate = rand::random::<u32>();
            if candidate != 0 && !guard.contains_key(&candidate) {
                break candidate;
            }
        };
        let token = ticket::sign_relay_token(&self.secret, tag, session_id, expires_at);
        guard.insert(
            tag,
            Allocation {
                session_id,
                slots: [None, None],
                expires_at,
            },
        );
        tracing::info!(session_id = %session_id, tag, expires_at, "relay allocation created");
        Ok(RelayAllocation {
            endpoint: self.config.endpoint.clone(),
            tag,
            token,
            expires_at,
            max_kbps: self.config.max_kbps,
        })
    }

    /// Lease metadata for a session, if one is still live.
    pub fn lease_info(&self, session_id: SessionId, now: i64) -> Option<RelayLeaseInfo> {
        let guard = self.allocations.lock().ok()?;
        guard
            .iter()
            .find(|(_, allocation)| {
                allocation.session_id == session_id && allocation.expires_at > now
            })
            .map(|(tag, allocation)| RelayLeaseInfo {
                tag: *tag,
                expires_at: allocation.expires_at,
                host_bound: allocation.slots[0].is_some(),
                controller_bound: allocation.slots[1].is_some(),
            })
    }

    /// Release every allocation owned by a session.
    pub fn release_session(&self, session_id: SessionId) -> usize {
        let Ok(mut guard) = self.allocations.lock() else {
            return 0;
        };
        let before = guard.len();
        guard.retain(|_, allocation| allocation.session_id != session_id);
        before - guard.len()
    }

    /// Remove expired allocations, returning how many were dropped.
    pub fn prune_expired(&self, now: i64) -> usize {
        let Ok(mut guard) = self.allocations.lock() else {
            return 0;
        };
        let before = guard.len();
        guard.retain(|_, allocation| allocation.expires_at > now);
        before - guard.len()
    }

    /// Receive loop; runs until the socket fails fatally or the task is aborted.
    pub async fn run(self: Arc<Self>) {
        let mut buffer = vec![0u8; MAX_RELAY_DATAGRAM];
        loop {
            match self.socket.recv_from(&mut buffer).await {
                Ok((len, source)) => self.handle_datagram(&buffer[..len], source).await,
                Err(err) => {
                    self.stats.send_errors.fetch_add(1, Ordering::Relaxed);
                    tracing::warn!(error = %err, "relay receive failed");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
    }

    /// Start the periodic expiry sweep; abort the handle on shutdown.
    pub fn spawn_cleanup(self: &Arc<Self>) -> JoinHandle<()> {
        let service = Arc::clone(self);
        tokio::spawn(async move {
            let interval = service
                .config
                .cleanup_interval
                .max(Duration::from_millis(10));
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let removed = service.prune_expired(now_ms());
                if removed > 0 {
                    tracing::debug!(removed, "expired relay allocations removed");
                }
            }
        })
    }

    async fn handle_datagram(&self, datagram: &[u8], source: SocketAddr) {
        let Some((tag, slot, _payload)) = parse_relay_datagram(datagram) else {
            self.stats.dropped_malformed.fetch_add(1, Ordering::Relaxed);
            return;
        };
        let now = now_ms();
        let target = {
            let Ok(mut guard) = self.allocations.lock() else {
                self.stats.send_errors.fetch_add(1, Ordering::Relaxed);
                return;
            };
            let expires_at = match guard.get(&tag) {
                Some(allocation) => allocation.expires_at,
                None => {
                    self.stats
                        .dropped_unknown_tag
                        .fetch_add(1, Ordering::Relaxed);
                    return;
                }
            };
            if expires_at <= now {
                guard.remove(&tag);
                self.stats.dropped_expired.fetch_add(1, Ordering::Relaxed);
                return;
            }
            let index = match slot {
                SLOT_HOST => 0usize,
                SLOT_CONTROLLER => 1usize,
                _ => {
                    self.stats.dropped_malformed.fetch_add(1, Ordering::Relaxed);
                    return;
                }
            };
            let allocation = match guard.get_mut(&tag) {
                Some(allocation) => allocation,
                None => {
                    self.stats
                        .dropped_unknown_tag
                        .fetch_add(1, Ordering::Relaxed);
                    return;
                }
            };
            match allocation.slots[index] {
                None => {
                    allocation.slots[index] = Some(source);
                    tracing::debug!(tag, slot, %source, "relay slot bound");
                    allocation.slots[1 - index]
                }
                Some(bound) if bound != source => {
                    self.stats.dropped_spoofed.fetch_add(1, Ordering::Relaxed);
                    tracing::debug!(tag, slot, %source, %bound, "relay slot address mismatch");
                    return;
                }
                Some(_) => allocation.slots[1 - index],
            }
        };

        let Some(destination) = target else {
            self.stats.dropped_unpaired.fetch_add(1, Ordering::Relaxed);
            return;
        };
        match self.socket.send_to(datagram, destination).await {
            Ok(sent) => {
                self.stats.forwarded.fetch_add(1, Ordering::Relaxed);
                self.stats
                    .bytes_forwarded
                    .fetch_add(sent as u64, Ordering::Relaxed);
            }
            Err(err) => {
                self.stats.send_errors.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(error = %err, %destination, "relay forward failed");
            }
        }
    }
}

/// Parse tag, slot and payload from a datagram.
pub fn parse_relay_datagram(datagram: &[u8]) -> Option<(u32, u8, &[u8])> {
    if datagram.len() < RELAY_HEADER_LEN {
        return None;
    }
    let tag = u32::from_be_bytes([datagram[0], datagram[1], datagram[2], datagram[3]]);
    let slot = datagram[4];
    Some((tag, slot, &datagram[RELAY_HEADER_LEN..]))
}

/// Build a datagram for tests and client-side relay drivers.
pub fn build_relay_datagram(tag: u32, slot: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(RELAY_HEADER_LEN + payload.len());
    out.extend_from_slice(&tag.to_be_bytes());
    out.push(slot);
    out.extend_from_slice(payload);
    out
}

fn advertised_endpoint(bound: SocketAddr) -> String {
    if bound.ip().is_unspecified() {
        // Loopback fallback keeps local development working; deployments that
        // listen on a wildcard address should set relay_endpoint explicitly.
        format!("127.0.0.1:{}", bound.port())
    } else {
        bound.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config() -> RelayConfig {
        RelayConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            endpoint: String::new(),
            allocation_ttl: Duration::from_secs(60),
            cleanup_interval: Duration::from_secs(10),
            max_kbps: 4_000,
        }
    }

    #[tokio::test]
    async fn allocate_and_prune() {
        let relay = RelayService::bind(test_config(), b"relay-test-secret-0123456789".to_vec())
            .await
            .unwrap();
        let session = SessionId::generate();
        let now = now_ms();
        let allocation = relay.allocate(session, now).unwrap();
        assert!(allocation.endpoint.starts_with("127.0.0.1:"));
        assert_eq!(allocation.max_kbps, 4_000);
        assert!(allocation.expires_at > now);
        let lease = relay.lease_info(session, now).unwrap();
        assert!(!lease.host_bound);
        ticket::verify_relay_token(
            b"relay-test-secret-0123456789",
            &allocation.token,
            lease.tag,
            session,
            now,
        )
        .unwrap();
        assert_eq!(relay.prune_expired(now + 120_000), 1);
        assert_eq!(relay.allocation_count(), 0);
        assert_eq!(relay.prune_expired(now + 120_000), 0);
    }

    /// 会话之间不能互相干扰：别人的租约既不该被我的分配挤掉，
    /// 也不该被我的释放清掉——否则一个会话能间接踢掉另一个会话的中继。
    #[tokio::test]
    async fn allocations_are_isolated_between_sessions() {
        let relay = RelayService::bind(test_config(), b"relay-test-secret-0123456789".to_vec())
            .await
            .unwrap();
        let now = now_ms();
        let mine = SessionId::generate();
        let theirs = SessionId::generate();
        let my_allocation = relay.allocate(mine, now).unwrap();
        let their_allocation = relay.allocate(theirs, now).unwrap();
        assert_ne!(my_allocation.tag, their_allocation.tag);
        assert_eq!(relay.allocation_count(), 2);

        // 我再分配一次（会 retain 一遍表），对方的租约必须还在。
        let _ = relay.allocate(mine, now).unwrap();
        assert!(
            relay.lease_info(theirs, now).is_some(),
            "another session's lease must survive my reallocation"
        );

        // 释放我的：只掉我这一条。
        assert_eq!(relay.release_session(mine), 1);
        assert!(relay.lease_info(mine, now).is_none());
        assert!(
            relay.lease_info(theirs, now).is_some(),
            "releasing one session must not touch another"
        );
        assert_eq!(relay.release_session(theirs), 1);
        assert_eq!(relay.allocation_count(), 0);
    }

    /// 过期之后即使没 prune，`lease_info` 也不能再返回租约。
    #[tokio::test]
    async fn an_expired_lease_is_not_reported_even_before_pruning() {
        let relay = RelayService::bind(test_config(), b"relay-test-secret-0123456789".to_vec())
            .await
            .unwrap();
        let session = SessionId::generate();
        let now = now_ms();
        relay.allocate(session, now).unwrap();
        let after_ttl = now + 120_000;
        assert!(
            relay.lease_info(session, after_ttl).is_none(),
            "an expired lease must not be reported"
        );
        // 表里还在（等清理），但对调用方已经不可见。
        assert_eq!(relay.allocation_count(), 1);
        assert_eq!(relay.prune_expired(after_ttl), 1);
    }

    /// 标签不能是 0，且在大量分配下不重复。
    #[tokio::test]
    async fn tags_are_nonzero_and_unique() {
        let relay = RelayService::bind(test_config(), b"relay-test-secret-0123456789".to_vec())
            .await
            .unwrap();
        let now = now_ms();
        let mut tags = std::collections::HashSet::new();
        for _ in 0..200 {
            let allocation = relay.allocate(SessionId::generate(), now).unwrap();
            assert_ne!(allocation.tag, 0, "tag 0 must never be handed out");
            assert!(
                tags.insert(allocation.tag),
                "duplicate tag {}",
                allocation.tag
            );
        }
        assert_eq!(relay.allocation_count(), 200);
    }

    #[tokio::test]
    async fn reallocation_rotates_tag_for_session() {
        let relay = RelayService::bind(test_config(), b"relay-test-secret-0123456789".to_vec())
            .await
            .unwrap();
        let session = SessionId::generate();
        let now = now_ms();
        let first = relay.allocate(session, now).unwrap();
        let first_tag = relay.lease_info(session, now).unwrap().tag;
        let second = relay.allocate(session, now).unwrap();
        let second_tag = relay.lease_info(session, now).unwrap().tag;
        assert_ne!(first_tag, second_tag);
        assert_ne!(first.token, second.token);
        assert_eq!(relay.allocation_count(), 1);
    }

    #[test]
    fn datagram_parser_validates_length() {
        let datagram = build_relay_datagram(7, SLOT_CONTROLLER, b"payload");
        let (tag, slot, payload) = parse_relay_datagram(&datagram).unwrap();
        assert_eq!(tag, 7);
        assert_eq!(slot, SLOT_CONTROLLER);
        assert_eq!(payload, b"payload");
        assert!(parse_relay_datagram(&[0u8; 4]).is_none());
    }
}
