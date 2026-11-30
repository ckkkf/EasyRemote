//! End-to-end proof of the peer session: handshake, encrypted control channel,
//! input, clipboard, media and a real file transfer over the reliable stream.
//!
//! Two real UDP sockets on loopback drive the production session code path; the
//! only stand-in is the screen content itself.

use er_agent::session::{establish, Role, SessionConfig, SessionEvent, SessionHandle};
use er_core::ids::{DeviceId, SessionId};
use er_crypto::identity::DeviceIdentity;
use er_crypto::ticket::{sign_ticket, SessionTicket};
use er_files::{
    run_receiver, run_sender, FileReceiver, FileSender, ReceiverConfig, SenderConfig, TransferEvent,
};
use er_proto::clipboard::{ClipboardContent, ClipboardUpdate};
use er_proto::framing::{Frame, FrameKind};
use er_proto::input::{InputEvent, KeyCode};
use er_proto::peer::PeerMessage;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "er-agent-e2e-{tag}-{}-{}",
        std::process::id(),
        er_core::ids::Id128::generate().encode()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn deterministic_bytes(len: usize, seed: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    let mut state = seed;
    for _ in 0..len {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        out.push((state >> 33) as u8);
    }
    out
}

/// Annex-B IDR access unit used as a stand-in for encoded screen content.
fn fake_idr(size: usize) -> Vec<u8> {
    let mut frame = vec![0u8, 0, 0, 1, 0x65];
    frame.extend(deterministic_bytes(size, 7));
    frame
}

struct Pair {
    host: SessionHandle,
    controller: SessionHandle,
    _sockets: (Arc<UdpSocket>, Arc<UdpSocket>),
}

async fn connect_pair(ticket: &str) -> Pair {
    let session_id = SessionId::generate();
    let host_identity = DeviceIdentity::generate();
    let controller_identity = DeviceIdentity::generate();

    let host_socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let controller_socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let host_addr = host_socket.local_addr().unwrap();
    let controller_addr = controller_socket.local_addr().unwrap();

    let mut host_cfg = SessionConfig::new(Role::Host, session_id, controller_addr);
    host_cfg.handshake_timeout = Duration::from_secs(5);
    let mut controller_cfg = SessionConfig::new(Role::Controller, session_id, host_addr);
    controller_cfg.handshake_timeout = Duration::from_secs(5);

    let (host_res, controller_res) = tokio::join!(
        establish(
            host_socket.clone(),
            host_addr,
            controller_addr,
            &host_identity,
            Some(controller_identity.noise_static_public()),
            ticket,
            host_cfg,
        ),
        establish(
            controller_socket.clone(),
            controller_addr,
            host_addr,
            &controller_identity,
            Some(host_identity.noise_static_public()),
            ticket,
            controller_cfg,
        ),
    );
    Pair {
        host: host_res.expect("host session"),
        controller: controller_res.expect("controller session"),
        _sockets: (host_socket, controller_socket),
    }
}

fn ticket_for(host: DeviceId, controller: DeviceId) -> String {
    let ticket = SessionTicket::new(SessionId::generate(), host, controller, 0b0011_1111, 300);
    sign_ticket(b"e2e-secret", &ticket).unwrap()
}

async fn next_control(handle: &mut SessionHandle) -> Frame {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), handle.events.recv())
            .await
            .expect("control frame within 5s")
            .expect("session open");
        if let SessionEvent::ControlFrame(frame) = event {
            return frame;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn handshake_establishes_authenticated_channel() {
    let host_id = DeviceId::generate();
    let controller_id = DeviceId::generate();
    let ticket = ticket_for(host_id, controller_id);
    let mut pair = connect_pair(&ticket).await;
    for handle in [&mut pair.host, &mut pair.controller] {
        let event = tokio::time::timeout(Duration::from_secs(5), handle.events.recv())
            .await
            .expect("established event")
            .expect("channel open");
        assert!(matches!(event, SessionEvent::Established { .. }));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mismatched_ticket_breaks_the_handshake() {
    let host_id = DeviceId::generate();
    let controller_id = DeviceId::generate();
    let good = ticket_for(host_id, controller_id);
    let bad = ticket_for(host_id, controller_id);
    let session_id = SessionId::generate();
    let host_identity = DeviceIdentity::generate();
    let controller_identity = DeviceIdentity::generate();
    let host_socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let controller_socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let host_addr = host_socket.local_addr().unwrap();
    let controller_addr = controller_socket.local_addr().unwrap();
    let mut host_cfg = SessionConfig::new(Role::Host, session_id, controller_addr);
    host_cfg.handshake_timeout = Duration::from_millis(700);
    let mut controller_cfg = SessionConfig::new(Role::Controller, session_id, host_addr);
    controller_cfg.handshake_timeout = Duration::from_millis(700);
    let (host_res, controller_res) = tokio::join!(
        establish(
            host_socket,
            host_addr,
            controller_addr,
            &host_identity,
            Some(controller_identity.noise_static_public()),
            &good,
            host_cfg,
        ),
        establish(
            controller_socket,
            controller_addr,
            host_addr,
            &controller_identity,
            Some(host_identity.noise_static_public()),
            &bad,
            controller_cfg,
        ),
    );
    assert!(
        host_res.is_err() || controller_res.is_err(),
        "sessions with different tickets must not establish"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn input_clipboard_and_video_travel_both_ways() {
    let host_id = DeviceId::generate();
    let controller_id = DeviceId::generate();
    let ticket = ticket_for(host_id, controller_id);
    let mut pair = connect_pair(&ticket).await;

    let key = PeerMessage::Input {
        event: InputEvent::Key {
            code: KeyCode::new(0x04),
            pressed: true,
            modifiers: 0,
        },
    };
    pair.controller.send_json(&key).await.unwrap();
    let frame = next_control(&mut pair.host).await;
    assert_eq!(PeerMessage::decode(&frame.payload).unwrap(), key);

    let update = ClipboardUpdate::new(
        1,
        controller_id,
        ClipboardContent::Text {
            text: "hello 剪贴板".into(),
        },
    )
    .unwrap();
    pair.controller
        .send_json(&PeerMessage::Clipboard {
            update: update.clone(),
        })
        .await
        .unwrap();
    let frame = next_control(&mut pair.host).await;
    match PeerMessage::decode(&frame.payload).unwrap() {
        PeerMessage::Clipboard { update: got } => {
            got.verify().unwrap();
            assert_eq!(got.content, update.content);
        }
        other => panic!("unexpected message {}", other.name()),
    }

    let idr = fake_idr(4096);
    pair.host.send_video(idr.clone(), true).await.unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), pair.controller.events.recv())
            .await
            .expect("video within 5s")
            .expect("session open");
        if let SessionEvent::Video(frame) = event {
            assert_eq!(frame.data, idr);
            assert!(frame.keyframe);
            break;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn file_transfer_completes_over_the_encrypted_session() {
    let host_id = DeviceId::generate();
    let controller_id = DeviceId::generate();
    let ticket = ticket_for(host_id, controller_id);
    let mut pair = connect_pair(&ticket).await;

    let work = temp_dir("files");
    let source = work.join("payload.bin");
    let payload = deterministic_bytes(256 * 1024 + 7, 42);
    std::fs::write(&source, &payload).unwrap();
    let receive_root = work.join("received");

    let mut host_events = std::mem::replace(&mut pair.host.events, mpsc::channel(1).1);
    let mut controller_events = std::mem::replace(&mut pair.controller.events, mpsc::channel(1).1);

    let (to_receiver_tx, to_receiver_rx) = mpsc::channel::<Frame>(64);
    let (from_receiver_tx, mut from_receiver_rx) = mpsc::channel::<Frame>(64);
    let (to_sender_tx, to_sender_rx) = mpsc::channel::<Frame>(64);
    let (from_sender_tx, mut from_sender_rx) = mpsc::channel::<Frame>(64);

    let host_control = pair.host.control_out.clone();
    let host_pump = tokio::spawn(async move {
        loop {
            tokio::select! {
                event = host_events.recv() => match event {
                    Some(SessionEvent::ControlFrame(frame)) => {
                        if frame.kind != FrameKind::File {
                            continue;
                        }
                        if to_receiver_tx.send(frame).await.is_err() {
                            break;
                        }
                    }
                    Some(SessionEvent::Closed(_)) | None => break,
                    _ => {}
                },
                out = from_receiver_rx.recv() => match out {
                    Some(frame) => { if host_control.send(frame).await.is_err() { break; } }
                    None => break,
                }
            }
        }
    });

    let controller_control = pair.controller.control_out.clone();
    let controller_pump = tokio::spawn(async move {
        loop {
            tokio::select! {
                event = controller_events.recv() => match event {
                    Some(SessionEvent::ControlFrame(frame)) => {
                        if frame.kind != FrameKind::File {
                            continue;
                        }
                        if to_sender_tx.send(frame).await.is_err() {
                            break;
                        }
                    }
                    Some(SessionEvent::Closed(_)) | None => break,
                    _ => {}
                },
                out = from_sender_rx.recv() => match out {
                    Some(frame) => { if controller_control.send(frame).await.is_err() { break; } }
                    None => break,
                }
            }
        }
    });

    let receiver = FileReceiver::new(ReceiverConfig::new(&receive_root))
        .await
        .unwrap();
    let (receiver_events_tx, mut receiver_events_rx) = mpsc::channel::<TransferEvent>(64);
    let receiver_task = tokio::spawn(async move {
        run_receiver(
            receiver,
            to_receiver_rx,
            from_receiver_tx,
            receiver_events_tx,
        )
        .await
    });

    let sender = FileSender::open(&source, SenderConfig::default())
        .await
        .unwrap();
    let (sender_events_tx, mut sender_events_rx) = mpsc::channel::<TransferEvent>(64);
    let sender_task = tokio::spawn(async move {
        run_sender(sender, to_sender_rx, from_sender_tx, sender_events_tx).await
    });

    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let received_path = loop {
        let event = tokio::time::timeout_at(deadline, receiver_events_rx.recv())
            .await
            .expect("receiver event before timeout");
        match event {
            Some(TransferEvent::Completed { path, bytes, .. }) => {
                assert_eq!(bytes, payload.len() as u64);
                break path;
            }
            Some(TransferEvent::Failed { code, message, .. }) => {
                panic!("receiver failed: {code} {message}")
            }
            Some(_) => {}
            None => panic!("receiver channel closed"),
        }
    };

    let received = received_path.expect("path present");
    let written = std::fs::read(&received).unwrap();
    assert_eq!(written, payload, "received bytes must match the source");

    let _ = tokio::time::timeout(Duration::from_secs(10), sender_events_rx.recv()).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), receiver_task).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), sender_task).await;
    host_pump.abort();
    controller_pump.abort();
    std::fs::remove_dir_all(&work).ok();
}
