//! Host capture -> encode -> encrypted session -> decode, over real UDP.
//!
//! The source is synthetic (documented as non-production capture) because a CI
//! machine has no screen permission; everything after the source is the real
//! production path, including the ffmpeg encoder/decoder processes and the
//! Noise-secured session.

use er_agent::session::{establish_controller, establish_host, Role, SessionConfig};
use er_core::ids::{DeviceId, SessionId};
use er_crypto::identity::DeviceIdentity;
use er_crypto::ticket::{sign_ticket, SessionTicket};
use er_daemon::{run_controller_media, run_host_media};
use er_media::capture::synthetic::SyntheticSource;
use er_media::capture::CaptureConfig;
use er_media::decode::FfmpegDecoder;
use er_media::encode::{EncoderConfig, FfmpegEncoder};
use er_net::path::PathKind;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn encoded_screen_frames_reach_the_decoder() {
    let session_id = SessionId::generate();
    let host_id = DeviceId::generate();
    let controller_id = DeviceId::generate();
    let ticket = sign_ticket(
        b"media-e2e-secret",
        &SessionTicket::new(session_id, host_id, controller_id, 0b0011_1111, 300),
    )
    .unwrap();
    let host_identity = DeviceIdentity::generate();
    let controller_identity = DeviceIdentity::generate();
    let host_socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let controller_socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let host_addr = host_socket.local_addr().unwrap();
    let controller_addr = controller_socket.local_addr().unwrap();

    let host_config = SessionConfig::new(Role::Host, session_id, controller_addr);
    let mut controller_config = SessionConfig::new(Role::Controller, session_id, host_addr);
    controller_config.handshake_timeout = Duration::from_secs(3);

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
    let (controller, path) = establish_controller(
        controller_socket,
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
    assert_eq!(path, PathKind::Direct);
    let host = host_task.await.expect("host task").expect("host session");

    // Host: synthetic 640x360@30 source, encoded in a dedicated thread.
    let capture = CaptureConfig {
        width: 640,
        height: 360,
        fps: 30,
        ..Default::default()
    };
    let mut encoder = FfmpegEncoder::new(EncoderConfig::new(640, 360, 30, 1_500)).unwrap();
    let mut source = SyntheticSource::new(capture).unwrap();
    let host_media = tokio::task::spawn_blocking(move || {
        run_host_media(&host, &mut source, &mut encoder, Some(30))
    });

    // Controller: decode whatever arrives.
    let mut decoder = FfmpegDecoder::new(Default::default()).unwrap();
    let mut controller_session = controller;
    let controller_media = tokio::task::spawn_blocking(move || {
        run_controller_media(
            &mut controller_session,
            &mut decoder,
            10,
            Duration::from_secs(8),
        )
    });

    let host_stats = host_media
        .await
        .expect("host task joins")
        .expect("host media");
    let stats = controller_media
        .await
        .expect("controller task joins")
        .expect("controller media");

    assert!(host_stats.frames_sent > 0, "host produced no access units");
    assert!(host_stats.keyframes > 0, "host produced no keyframe");
    assert!(
        stats.frames_received > 0,
        "no video frame reached the controller"
    );
    assert!(
        stats.frames_decoded >= 3,
        "decoder produced only {} frames from {} received",
        stats.frames_decoded,
        stats.frames_received
    );
    assert_eq!((stats.width, stats.height), (640, 360));
    assert!(stats.bytes_received > 0);
    println!(
        "host_sent={} keyframes={} bytes={} encode_ms={:.2} | decoded={} recv={} decode_ms={:.2} gap_ms={:.2}",
        host_stats.frames_sent,
        host_stats.keyframes,
        host_stats.bytes_sent,
        host_stats.avg_encode_ms,
        stats.frames_decoded,
        stats.frames_received,
        stats.avg_decode_ms,
        stats.avg_frame_gap_ms
    );
}
