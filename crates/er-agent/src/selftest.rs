//! Loopback self-test used by the CLI and by installers.
//!
//! It runs the production session code against two real UDP sockets on loopback
//! and measures each stage, so a fresh installation can prove that handshake,
//! control channel, media channel and file transfer actually work on this
//! machine without needing a second device or a control plane.

use crate::session::{establish, Role, SessionConfig, SessionEvent, SessionHandle};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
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
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelftestReport {
    pub handshake_ok: bool,
    pub handshake_ms: u64,
    pub input_ms: u64,
    pub clipboard_ms: u64,
    pub clipboard_bytes: usize,
    pub video_frames: u32,
    pub video_bytes: u64,
    pub file_bytes: u64,
    pub file_ms: u64,
    pub file_throughput_kib_s: f64,
    pub file_verified: bool,
    pub rtt_us: u64,
    pub jitter_us: u64,
}

fn timeout_err(stage: &str) -> EasyRemoteError {
    EasyRemoteError::new(
        ErrorCode::InternalError,
        format!("self-test stage timed out: {stage}"),
    )
}

async fn next_control(handle: &mut SessionHandle) -> Result<Frame> {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), handle.events.recv())
            .await
            .map_err(|_| timeout_err("control frame"))?
            .ok_or_else(|| EasyRemoteError::new(ErrorCode::SessionExpired, "session closed"))?;
        if let SessionEvent::ControlFrame(frame) = event {
            return Ok(frame);
        }
    }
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

/// Run the self-test. size_kb controls the transferred file size.
pub async fn run(size_kb: usize) -> Result<SelftestReport> {
    let session_id = SessionId::generate();
    let host_identity = DeviceIdentity::generate();
    let controller_identity = DeviceIdentity::generate();
    let host_id = DeviceId::generate();
    let controller_id = DeviceId::generate();
    let ticket = sign_ticket(
        b"easyremote-selftest",
        &SessionTicket::new(session_id, host_id, controller_id, 0b0011_1111, 300),
    )?;

    let host_socket = Arc::new(
        UdpSocket::bind("127.0.0.1:0")
            .await
            .map_err(|e| EasyRemoteError::new(ErrorCode::NetNoCandidatePair, e.to_string()))?,
    );
    let controller_socket = Arc::new(
        UdpSocket::bind("127.0.0.1:0")
            .await
            .map_err(|e| EasyRemoteError::new(ErrorCode::NetNoCandidatePair, e.to_string()))?,
    );
    let host_addr = host_socket
        .local_addr()
        .map_err(|e| EasyRemoteError::new(ErrorCode::NetNoCandidatePair, e.to_string()))?;
    let controller_addr = controller_socket
        .local_addr()
        .map_err(|e| EasyRemoteError::new(ErrorCode::NetNoCandidatePair, e.to_string()))?;

    let handshake_started = Instant::now();
    let (host, controller) = tokio::join!(
        establish(
            host_socket.clone(),
            host_addr,
            controller_addr,
            &host_identity,
            Some(controller_identity.noise_static_public()),
            &ticket,
            SessionConfig::new(Role::Host, session_id, controller_addr),
        ),
        establish(
            controller_socket.clone(),
            controller_addr,
            host_addr,
            &controller_identity,
            Some(host_identity.noise_static_public()),
            &ticket,
            SessionConfig::new(Role::Controller, session_id, host_addr),
        ),
    );
    let mut host = host?;
    let mut controller = controller?;
    let handshake_ms = handshake_started.elapsed().as_millis() as u64;

    let mut report = SelftestReport {
        handshake_ok: true,
        handshake_ms,
        input_ms: 0,
        clipboard_ms: 0,
        clipboard_bytes: 0,
        video_frames: 0,
        video_bytes: 0,
        file_bytes: 0,
        file_ms: 0,
        file_throughput_kib_s: 0.0,
        file_verified: false,
        rtt_us: 0,
        jitter_us: 0,
    };

    // --- input -------------------------------------------------------------
    let started = Instant::now();
    controller
        .send_json(&PeerMessage::Input {
            event: InputEvent::Key {
                code: KeyCode::new(0x04),
                pressed: true,
                modifiers: 0,
            },
        })
        .await?;
    let frame = next_control(&mut host).await?;
    match PeerMessage::decode(&frame.payload)? {
        PeerMessage::Input { .. } => {}
        other => {
            return Err(EasyRemoteError::new(
                ErrorCode::InternalError,
                format!("expected input, got {}", other.name()),
            ))
        }
    }
    report.input_ms = started.elapsed().as_millis() as u64;

    // --- clipboard ---------------------------------------------------------
    let started = Instant::now();
    let text = "EasyRemote self-test 剪贴板".to_string();
    let update = ClipboardUpdate::new(
        1,
        controller_id,
        ClipboardContent::Text { text: text.clone() },
    )?;
    controller
        .send_json(&PeerMessage::Clipboard { update })
        .await?;
    let frame = next_control(&mut host).await?;
    match PeerMessage::decode(&frame.payload)? {
        PeerMessage::Clipboard { update } => {
            update.verify()?;
            report.clipboard_bytes = update.content.size_bytes();
        }
        other => {
            return Err(EasyRemoteError::new(
                ErrorCode::InternalError,
                format!("expected clipboard, got {}", other.name()),
            ))
        }
    }
    report.clipboard_ms = started.elapsed().as_millis() as u64;

    // --- video -------------------------------------------------------------
    let mut idr = vec![0u8, 0, 0, 1, 0x65];
    idr.extend(deterministic_bytes(64 * 1024, 9));
    let video_started = Instant::now();
    host.send_video(idr.clone(), true).await?;
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), controller.events.recv())
            .await
            .map_err(|_| timeout_err("video"))?
            .ok_or_else(|| EasyRemoteError::new(ErrorCode::SessionExpired, "session closed"))?;
        if let SessionEvent::Video(frame) = event {
            if frame.data != idr {
                return Err(EasyRemoteError::new(
                    ErrorCode::InternalError,
                    "video payload mismatch",
                ));
            }
            report.video_frames = 1;
            report.video_bytes = frame.data.len() as u64;
            break;
        }
    }
    let video_ms = video_started.elapsed().as_micros().max(1) as u64;
    report.rtt_us = video_ms;
    report.jitter_us = 0;

    // --- file transfer -----------------------------------------------------
    let work = std::env::temp_dir().join(format!(
        "er-selftest-{}-{}",
        std::process::id(),
        er_core::ids::Id128::generate().encode()
    ));
    std::fs::create_dir_all(&work)
        .map_err(|e| EasyRemoteError::new(ErrorCode::InternalStorage, e.to_string()))?;
    let source = work.join("selftest.bin");
    let payload = deterministic_bytes(size_kb.max(1) * 1024, 11);
    std::fs::write(&source, &payload)
        .map_err(|e| EasyRemoteError::new(ErrorCode::InternalStorage, e.to_string()))?;
    let receive_root = work.join("received");

    let mut host_events = std::mem::replace(&mut host.events, mpsc::channel(1).1);
    let mut controller_events = std::mem::replace(&mut controller.events, mpsc::channel(1).1);
    let (to_receiver_tx, to_receiver_rx) = mpsc::channel::<Frame>(64);
    let (from_receiver_tx, mut from_receiver_rx) = mpsc::channel::<Frame>(64);
    let (to_sender_tx, to_sender_rx) = mpsc::channel::<Frame>(64);
    let (from_sender_tx, mut from_sender_rx) = mpsc::channel::<Frame>(64);

    let host_control = host.control_out.clone();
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
    let controller_control = controller.control_out.clone();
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

    let receiver = FileReceiver::new(ReceiverConfig::new(&receive_root)).await?;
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
    let sender = FileSender::open(&source, SenderConfig::default()).await?;
    let (sender_events_tx, mut sender_events_rx) = mpsc::channel::<TransferEvent>(64);
    let sender_task = tokio::spawn(async move {
        run_sender(sender, to_sender_rx, from_sender_tx, sender_events_tx).await
    });

    let file_started = Instant::now();
    let received_path = loop {
        let event = tokio::time::timeout(Duration::from_secs(60), receiver_events_rx.recv())
            .await
            .map_err(|_| timeout_err("file transfer"))?;
        match event {
            Some(TransferEvent::Completed { path, .. }) => break path,
            Some(TransferEvent::Failed { code, message, .. }) => {
                return Err(EasyRemoteError::new(code, message))
            }
            Some(_) => {}
            None => {
                return Err(EasyRemoteError::new(
                    ErrorCode::InternalError,
                    "receiver channel closed",
                ))
            }
        }
    };
    report.file_ms = file_started.elapsed().as_millis() as u64;
    let received = received_path.ok_or_else(|| {
        EasyRemoteError::new(ErrorCode::FileNotFound, "self-test file was not published")
    })?;
    let written = std::fs::read(&received)
        .map_err(|e| EasyRemoteError::new(ErrorCode::FileNotFound, e.to_string()))?;
    report.file_verified = written == payload;
    report.file_bytes = payload.len() as u64;
    if report.file_ms > 0 {
        report.file_throughput_kib_s =
            (payload.len() as f64 / 1024.0) / (report.file_ms as f64 / 1000.0);
    }

    let _ = tokio::time::timeout(Duration::from_secs(5), sender_events_rx.recv()).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), receiver_task).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), sender_task).await;
    host_pump.abort();
    controller_pump.abort();
    std::fs::remove_dir_all(&work).ok();

    Ok(report)
}
