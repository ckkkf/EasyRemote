//! Path selection: direct candidates first, relay fallback, and a hard failure
//! when neither works. Uses real UDP sockets and a real (test) relay forwarder.

use er_agent::session::{
    establish_controller, establish_host, Role, SessionConfig, SessionEvent, SessionHandle,
};
use er_core::ids::{DeviceId, SessionId};
use er_crypto::identity::DeviceIdentity;
use er_crypto::ticket::{sign_ticket, SessionTicket};
use er_net::path::PathKind;
use er_proto::framing::Frame;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

fn ticket_for(session: SessionId, host: DeviceId, controller: DeviceId) -> String {
    sign_ticket(
        b"path-test-secret",
        &SessionTicket::new(session, host, controller, 0b0011_1111, 300),
    )
    .unwrap()
}

async fn next_control(handle: &mut SessionHandle) -> Frame {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), handle.events.recv())
            .await
            .expect("control frame within 10s")
            .expect("session open");
        if let SessionEvent::ControlFrame(frame) = event {
            return frame;
        }
    }
}

/// Minimal relay: pairs the first two source addresses that speak on a tag and
/// forwards opaque payloads between them. Mirrors the production relay contract.
async fn spawn_relay() -> SocketAddr {
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let addr = socket.local_addr().unwrap();
    tokio::spawn(async move {
        let mut table: std::collections::HashMap<u32, [Option<SocketAddr>; 2]> =
            std::collections::HashMap::new();
        let mut buf = vec![0u8; 4096];
        loop {
            let (len, from) = match socket.recv_from(&mut buf).await {
                Ok(v) => v,
                Err(_) => break,
            };
            if len < 5 {
                continue;
            }
            let tag = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]);
            let slot = (buf[4] as usize).min(1);
            let payload = buf[5..len].to_vec();
            let entry = table.entry(tag).or_insert([None, None]);
            entry[slot] = Some(from);
            if let Some(peer) = entry[1 - slot] {
                let mut out = Vec::with_capacity(5 + payload.len());
                out.extend_from_slice(&tag.to_be_bytes());
                out.push(slot as u8);
                out.extend_from_slice(&payload);
                let _ = socket.send_to(&out, peer).await;
            }
        }
    });
    addr
}

fn dead_addr() -> SocketAddr {
    // Bound then dropped: nothing listens here, so probes go nowhere.
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = socket.local_addr().unwrap();
    drop(socket);
    addr
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn picks_a_live_candidate_after_a_dead_one() {
    let session = SessionId::generate();
    let host_id = DeviceId::generate();
    let controller_id = DeviceId::generate();
    let ticket = ticket_for(session, host_id, controller_id);

    let host_identity = DeviceIdentity::generate();
    let controller_identity = DeviceIdentity::generate();
    let host_socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let controller_socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let host_addr = host_socket.local_addr().unwrap();
    let controller_addr = controller_socket.local_addr().unwrap();

    let host_config = SessionConfig::new(Role::Host, session, controller_addr);
    let mut controller_config = SessionConfig::new(Role::Controller, session, host_addr);
    controller_config.handshake_timeout = Duration::from_millis(1500);

    let host_task = tokio::spawn({
        let socket = host_socket.clone();
        let identity = host_identity.clone();
        let peer = controller_identity.noise_static_public();
        let ticket = ticket.clone();
        async move {
            establish_host(
                socket,
                host_addr,
                &identity,
                Some(peer),
                &ticket,
                host_config,
                None,
                0,
            )
            .await
        }
    });

    // The dead candidate is tried first and must be skipped.
    let candidates = vec![dead_addr(), host_addr];
    let (controller, path) = establish_controller(
        controller_socket.clone(),
        controller_addr,
        &candidates,
        None,
        &controller_identity,
        Some(host_identity.noise_static_public()),
        &ticket,
        controller_config,
    )
    .await
    .expect("controller path");
    assert_eq!(path, PathKind::Direct);

    let mut host = host_task.await.expect("host task").expect("host session");
    controller
        .send_json(&er_proto::peer::PeerMessage::Ping { seq: 1, sent_us: 1 })
        .await
        .unwrap();
    let frame = next_control(&mut host).await;
    assert!(matches!(
        er_proto::peer::PeerMessage::decode(&frame.payload).unwrap(),
        er_proto::peer::PeerMessage::Ping { .. }
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn falls_back_to_the_relay_when_no_candidate_answers() {
    let session = SessionId::generate();
    let host_id = DeviceId::generate();
    let controller_id = DeviceId::generate();
    let ticket = ticket_for(session, host_id, controller_id);
    let relay_addr = spawn_relay().await;
    let relay_tag = 0x00C0_FFEE;

    let host_identity = DeviceIdentity::generate();
    let controller_identity = DeviceIdentity::generate();
    let host_socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let controller_socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let host_addr = host_socket.local_addr().unwrap();
    let controller_addr = controller_socket.local_addr().unwrap();

    let host_config = SessionConfig::new(Role::Host, session, controller_addr);
    let mut controller_config = SessionConfig::new(Role::Controller, session, host_addr);
    controller_config.handshake_timeout = Duration::from_millis(1200);

    let host_task = tokio::spawn({
        let socket = host_socket.clone();
        let identity = host_identity.clone();
        let peer = controller_identity.noise_static_public();
        let ticket = ticket.clone();
        async move {
            establish_host(
                socket,
                host_addr,
                &identity,
                Some(peer),
                &ticket,
                host_config,
                Some(relay_addr),
                relay_tag,
            )
            .await
        }
    });

    let candidates = vec![dead_addr()];
    let (controller, path) = establish_controller(
        controller_socket,
        controller_addr,
        &candidates,
        Some((relay_addr, relay_tag)),
        &controller_identity,
        Some(host_identity.noise_static_public()),
        &ticket,
        controller_config,
    )
    .await
    .expect("relay path");
    assert_eq!(path, PathKind::Relay);

    let mut host = host_task.await.expect("host task").expect("host session");
    controller
        .send_json(&er_proto::peer::PeerMessage::Ping { seq: 7, sent_us: 9 })
        .await
        .unwrap();
    let frame = next_control(&mut host).await;
    assert!(matches!(
        er_proto::peer::PeerMessage::decode(&frame.payload).unwrap(),
        er_proto::peer::PeerMessage::Ping { seq: 7, .. }
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reports_no_path_when_nothing_answers() {
    let session = SessionId::generate();
    let ticket = ticket_for(session, DeviceId::generate(), DeviceId::generate());
    let identity = DeviceIdentity::generate();
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let local = socket.local_addr().unwrap();
    let mut config = SessionConfig::new(Role::Controller, session, dead_addr());
    config.handshake_timeout = Duration::from_millis(400);
    let err = establish_controller(
        socket,
        local,
        &[dead_addr()],
        None,
        &identity,
        None,
        &ticket,
        config,
    )
    .await
    .expect_err("no path must fail");
    assert_eq!(err.code, er_core::error::ErrorCode::NetNoCandidatePair);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_times_out_without_any_peer() {
    let session = SessionId::generate();
    let ticket = ticket_for(session, DeviceId::generate(), DeviceId::generate());
    let identity = DeviceIdentity::generate();
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let local = socket.local_addr().unwrap();
    let mut config = SessionConfig::new(Role::Host, session, dead_addr());
    config.handshake_timeout = Duration::from_millis(300);
    let err = establish_host(socket, local, &identity, None, &ticket, config, None, 0)
        .await
        .expect_err("no peer must fail");
    assert_eq!(err.code, er_core::error::ErrorCode::SessionHandshakeFailed);
}
