//! The WebSocket media fallback inside a real session.
//!
//! What is real here: two UDP sockets, the Noise handshake, the reliable
//! control stream, the ffmpeg encoder that produces the access units, and the
//! er_proto::media_ws header that a browser would parse. The synthetic capture
//! source is the only stand-in (an automated test has no screen permission),
//! exactly as in media_pipeline.rs.
//!
//! Two properties are asserted that a placeholder implementation could not
//! fake: every fallback frame carries a decodable header with a monotonic frame
//! id and an Annex B payload, and input still crosses the same reliable channel
//! while the video is being queued.

use er_agent::session::{establish_controller, establish_host, Role, SessionConfig};
use er_agent::ws_media::{WsMediaConfig, WsMediaSend, WsMediaSendOutcome};
use er_core::ids::{DeviceId, SessionId};
use er_crypto::identity::DeviceIdentity;
use er_crypto::ticket::{sign_ticket, SessionTicket};
use er_media::capture::synthetic::SyntheticSource;
use er_media::capture::{CaptureConfig, FrameSource};
use er_media::encode::{Encoder, EncoderConfig, FfmpegEncoder};
use er_proto::framing::FrameKind;
use er_proto::input::{InputEvent, KeyCode};
use er_proto::media_ws::{WsVideoCodec, WsVideoHeader};
use er_proto::peer::PeerMessage;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;

fn encode_units(count: usize) -> Vec<(Vec<u8>, bool)> {
    let capture = CaptureConfig {
        width: 160,
        height: 90,
        fps: 10,
        ..Default::default()
    };
    let mut source = SyntheticSource::new(capture).expect("synthetic source");
    let mut encoder = FfmpegEncoder::new(EncoderConfig::new(160, 90, 10, 400)).expect("encoder");
    let mut units: Vec<(Vec<u8>, bool)> = Vec::new();
    while units.len() < count {
        let frame = source.next_frame().expect("capture frame");
        for unit in encoder.push_frame(&frame).expect("encode") {
            units.push((unit.data, unit.keyframe));
        }
    }
    units.truncate(count);
    units
}

struct Pair {
    host: er_agent::session::SessionHandle,
    controller: er_agent::session::SessionHandle,
}

async fn establish_pair(host_config: SessionConfig, controller_config: SessionConfig) -> Pair {
    let session_id = host_config.session_id;
    let host_id = DeviceId::generate();
    let controller_id = DeviceId::generate();
    let ticket = sign_ticket(
        b"ws-media-fallback-secret",
        &SessionTicket::new(session_id, host_id, controller_id, 0b0011_1111, 300),
    )
    .expect("ticket");
    let host_identity = DeviceIdentity::generate();
    let controller_identity = DeviceIdentity::generate();
    let host_socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("host socket"));
    let controller_socket = Arc::new(
        UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("controller socket"),
    );
    let host_addr = host_socket.local_addr().expect("host addr");
    let controller_addr = controller_socket.local_addr().expect("controller addr");

    let mut host_config = host_config;
    host_config.remote = controller_addr;
    let mut controller_config = controller_config;
    controller_config.remote = host_addr;

    let host_task = tokio::spawn({
        let socket = Arc::clone(&host_socket);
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
    let (controller, path) = establish_controller(
        Arc::clone(&controller_socket),
        controller_addr,
        &[host_addr],
        None,
        &controller_identity,
        Some(host_identity.noise_static_public()),
        &ticket,
        controller_config,
    )
    .await
    .expect("controller session");
    assert_eq!(path, er_net::path::PathKind::Direct);
    let host = host_task.await.expect("host task").expect("host session");
    Pair { host, controller }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fallback_frames_reach_the_peer_and_input_still_crosses() {
    let session_id = SessionId::generate();
    let mut host_config =
        SessionConfig::new(Role::Host, session_id, "127.0.0.1:9".parse().unwrap());
    host_config.ws_media = WsMediaConfig::enabled();
    let mut controller_config =
        SessionConfig::new(Role::Controller, session_id, "127.0.0.1:9".parse().unwrap());
    controller_config.handshake_timeout = Duration::from_secs(3);

    let Pair {
        mut host,
        mut controller,
    } = establish_pair(host_config, controller_config).await;
    let units = tokio::task::spawn_blocking(move || encode_units(6))
        .await
        .expect("encode task");
    assert_eq!(units.len(), 6);

    // Controller: collect the fallback frames, then send one input event.
    let controller_task = tokio::spawn(async move {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut payloads: Vec<(u32, bool, u64, Vec<u8>)> = Vec::new();
        while payloads.len() < 6 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out after {} frames",
                payloads.len()
            );
            match tokio::time::timeout(remaining, controller.events.recv()).await {
                Ok(Some(er_agent::session::SessionEvent::ControlFrame(frame)))
                    if frame.kind == FrameKind::Video =>
                {
                    let (header, data) = WsVideoHeader::decode(&frame.payload).expect("header");
                    payloads.push((
                        header.frame_id,
                        header.keyframe,
                        header.timestamp_us,
                        data.to_vec(),
                    ));
                }
                Ok(Some(_)) => continue,
                Ok(None) => panic!("controller events ended after {} frames", payloads.len()),
                Err(_) => panic!("timed out after {} frames", payloads.len()),
            }
        }
        controller
            .send_json(&PeerMessage::Input {
                event: InputEvent::Key {
                    code: KeyCode::new(0x04),
                    pressed: true,
                    modifiers: 0,
                },
            })
            .await
            .expect("input send");
        // Hold the session open until the host confirms it saw the input.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(200), controller.events.recv()).await {
                Ok(Some(er_agent::session::SessionEvent::ControlFrame(frame)))
                    if frame.kind == FrameKind::Control =>
                {
                    if let Ok(PeerMessage::End { .. }) = PeerMessage::decode(&frame.payload) {
                        break;
                    }
                }
                _ => continue,
            }
        }
        payloads
    });

    for (index, (data, keyframe)) in units.iter().enumerate() {
        let outcome = host
            .send_video_ws(
                data,
                *keyframe,
                index as u64 * 33_000,
                WsVideoCodec::AvcAnnexB,
            )
            .await
            .expect("queue fallback frame")
            .is_queued();
        assert!(outcome, "frame {index} was refused by the fallback channel");
    }

    // Host: wait for the input event, then end the session.
    let mut got_input = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !got_input {
        match tokio::time::timeout(Duration::from_millis(500), host.events.recv()).await {
            Ok(Some(er_agent::session::SessionEvent::ControlFrame(frame)))
                if frame.kind == FrameKind::Control =>
            {
                if let Ok(PeerMessage::Input {
                    event: InputEvent::Key { code, pressed, .. },
                }) = PeerMessage::decode(&frame.payload)
                {
                    assert_eq!(code, KeyCode::new(0x04));
                    assert!(pressed);
                    got_input = true;
                }
            }
            _ => continue,
        }
    }
    assert!(
        got_input,
        "the input event never crossed the reliable channel"
    );
    host.send_control(er_proto::framing::Frame::new(
        FrameKind::Control,
        PeerMessage::End {
            reason: "test-done".into(),
        }
        .encode()
        .expect("end"),
    ))
    .await
    .expect("end");

    let payloads = controller_task.await.expect("controller task");
    assert_eq!(payloads.len(), 6, "every fallback frame must arrive");
    for (index, (frame_id, keyframe, timestamp_us, data)) in payloads.iter().enumerate() {
        assert_eq!(
            *frame_id, index as u32,
            "frame ids must be monotonic and gapless"
        );
        assert_eq!(
            *timestamp_us,
            index as u64 * 33_000,
            "timestamps must be the queued ones"
        );
        if index == 0 {
            assert!(*keyframe, "the stream must open with a keyframe");
        }
        assert!(
            data.starts_with(&[0, 0, 0, 1]) || data.starts_with(&[0, 0, 1]),
            "frame {index} is not an Annex B access unit"
        );
    }

    // The budget must be paid back once the frames left: a leak here would look
    // like permanent backpressure after a few frames.
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut stats = host.ws_media_stats();
    while stats.inflight_bytes != 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
        stats = host.ws_media_stats();
    }
    assert_eq!(stats.frames_queued, 6);
    assert_eq!(
        stats.inflight_bytes, 0,
        "queued bytes must be released: {stats:?}"
    );
    assert_eq!(stats.frames_dropped_backpressure, 0);
    println!("ws media stats: {stats:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_disabled_fallback_sends_nothing() {
    let session_id = SessionId::generate();
    let host_config = SessionConfig::new(Role::Host, session_id, "127.0.0.1:9".parse().unwrap());
    // Default config: the fallback is off, so a native session never pays for it.
    let mut controller_config =
        SessionConfig::new(Role::Controller, session_id, "127.0.0.1:9".parse().unwrap());
    controller_config.handshake_timeout = Duration::from_secs(3);
    let Pair {
        host,
        mut controller,
    } = establish_pair(host_config, controller_config).await;

    match host
        .send_video_ws(b"payload", true, 0, WsVideoCodec::AvcAnnexB)
        .await
    {
        Ok(WsMediaSend::Disabled) => {}
        other => panic!("expected the disabled outcome, got {other:?}"),
    }
    // The channel is idle: a short wait must not produce a video frame. The
    // Established event is expected and ignored; a Video frame is not.
    let deadline = Instant::now() + Duration::from_millis(400);
    while Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(100), controller.events.recv()).await {
            Ok(Some(er_agent::session::SessionEvent::ControlFrame(frame)))
                if frame.kind == FrameKind::Video =>
            {
                panic!("no frame may be sent when the fallback is off")
            }
            _ => {}
        }
    }
    assert_eq!(
        host.ws_media_stats().frames_queued,
        0,
        "a disabled channel must not queue anything"
    );
    match host
        .send_video_ws(b"payload", true, 0, WsVideoCodec::AvcAnnexB)
        .await
    {
        Ok(WsMediaSend::Disabled) => {}
        other => panic!("expected the disabled outcome, got {other:?}"),
    }
    assert_eq!(host.ws_media_stats().frames_dropped_disabled, 2);
    let _ = WsMediaSendOutcome::Disabled;
}
