//! Real UDP relay tests: two operating-system sockets exchange opaque
//! datagrams through the relay service.

use er_core::ids::SessionId;
use er_server::relay::{
    build_relay_datagram, RelayConfig, RelayService, SLOT_CONTROLLER, SLOT_HOST,
};
use er_server::util::now_ms;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::time::timeout;

fn relay_config(ttl_ms: u64) -> RelayConfig {
    RelayConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        endpoint: String::new(),
        allocation_ttl: Duration::from_millis(ttl_ms),
        cleanup_interval: Duration::from_secs(1),
        max_kbps: 9_000,
    }
}

async fn start_relay(ttl_ms: u64) -> Arc<RelayService> {
    let relay = RelayService::bind(
        relay_config(ttl_ms),
        b"udp-integration-secret-0123456789".to_vec(),
    )
    .await
    .expect("relay bind");
    tokio::spawn(Arc::clone(&relay).run());
    relay
}

async fn recv(socket: &UdpSocket, ms: u64) -> Option<Vec<u8>> {
    let mut buffer = vec![0u8; 2048];
    match timeout(Duration::from_millis(ms), socket.recv_from(&mut buffer)).await {
        Ok(Ok((len, _))) => Some(buffer[..len].to_vec()),
        _ => None,
    }
}

#[tokio::test]
async fn forwards_datagrams_between_peers_and_drops_invalid_traffic() {
    let relay = start_relay(30_000).await;
    let endpoint = relay.local_addr().unwrap();
    let session = SessionId::generate();
    let now = now_ms();
    let allocation = relay.allocate(session, now).unwrap();
    assert_eq!(allocation.max_kbps, 9_000);
    let tag = relay.lease_info(session, now).unwrap().tag;

    let host = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let controller = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let attacker = UdpSocket::bind("127.0.0.1:0").await.unwrap();

    // Binary payload: the relay must not touch it.
    let host_payload = vec![0u8, 1, 2, 0xfe, 0xff];
    let controller_payload = b"controller-screen-frame".to_vec();

    // Host speaks first; the controller slot is still unbound, so the packet is
    // dropped rather than queued.
    host.send_to(
        &build_relay_datagram(tag, SLOT_HOST, &host_payload),
        endpoint,
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(relay.stats().dropped_unpaired, 1);

    // Controller binds its slot and reaches the host byte-for-byte.
    controller
        .send_to(
            &build_relay_datagram(tag, SLOT_CONTROLLER, &controller_payload),
            endpoint,
        )
        .await
        .unwrap();
    let received = recv(&host, 1_000)
        .await
        .expect("host receives controller datagram");
    assert_eq!(
        received,
        build_relay_datagram(tag, SLOT_CONTROLLER, &controller_payload)
    );

    // Host -> controller, unchanged.
    host.send_to(
        &build_relay_datagram(tag, SLOT_HOST, &host_payload),
        endpoint,
    )
    .await
    .unwrap();
    let received = recv(&controller, 1_000)
        .await
        .expect("controller receives host datagram");
    assert_eq!(
        received,
        build_relay_datagram(tag, SLOT_HOST, &host_payload)
    );

    // A third socket cannot steal a bound slot.
    attacker
        .send_to(&build_relay_datagram(tag, SLOT_HOST, b"spoof"), endpoint)
        .await
        .unwrap();
    assert!(recv(&controller, 250).await.is_none());
    assert_eq!(relay.stats().dropped_spoofed, 1);

    // Unknown tags are dropped and counted.
    let unknown_tag = tag.wrapping_add(1);
    host.send_to(
        &build_relay_datagram(unknown_tag, SLOT_HOST, b"unknown"),
        endpoint,
    )
    .await
    .unwrap();
    assert!(recv(&controller, 250).await.is_none());
    assert_eq!(relay.stats().dropped_unknown_tag, 1);

    // Truncated datagrams are dropped.
    host.send_to(&[0u8; 3], endpoint).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(relay.stats().dropped_malformed, 1);

    let stats = relay.stats();
    assert_eq!(stats.forwarded, 2);
    let expected_bytes = (host_payload.len() + 5 + controller_payload.len() + 5) as u64;
    assert_eq!(stats.bytes_forwarded, expected_bytes);
    let lease = relay.lease_info(session, now_ms()).expect("lease");
    assert!(lease.host_bound && lease.controller_bound);
    assert_eq!(relay.allocation_count(), 1);
}

#[tokio::test]
async fn expired_allocations_reject_traffic_and_are_pruned() {
    let relay = start_relay(120).await;
    let endpoint = relay.local_addr().unwrap();
    let session = SessionId::generate();
    let now = now_ms();
    relay.allocate(session, now).unwrap();
    let tag = relay.lease_info(session, now).unwrap().tag;
    let host = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let controller = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    host.send_to(&build_relay_datagram(tag, SLOT_HOST, b"a"), endpoint)
        .await
        .unwrap();
    controller
        .send_to(&build_relay_datagram(tag, SLOT_CONTROLLER, b"b"), endpoint)
        .await
        .unwrap();
    let _ = recv(&host, 500).await;

    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(relay.lease_info(session, now_ms()).is_none());
    host.send_to(&build_relay_datagram(tag, SLOT_HOST, b"late"), endpoint)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(relay.stats().dropped_expired, 1);
    assert_eq!(relay.allocation_count(), 0);
    assert_eq!(relay.prune_expired(now_ms()), 0);

    // The periodic sweep (invoked directly) removes stale leases.
    let second = SessionId::generate();
    relay.allocate(second, now_ms()).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(relay.prune_expired(now_ms()), 1);
    assert_eq!(relay.allocation_count(), 0);
}
