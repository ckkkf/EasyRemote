//! WebSocket media bridge: two real clients through the real router.
//!
//! The host and the browser controller each open a real WebSocket upgrade on a
//! loopback listener served by the production axum router, authenticate with
//! their device token, and exchange one video frame and one input event. The
//! bridge only forwards what it actually received, so the assertions on the
//! stats endpoint are evidence, not decoration.

mod support;

use axum::http::HeaderValue;
use bytes::Bytes;
use er_core::ids::{DeviceId, SessionId};
use er_proto::api::SessionState;
use er_proto::capability::Platform;
use er_proto::framing::{Frame, FrameKind};
use er_proto::input::InputEvent;
use er_proto::media_ws::{MediaBridgeMessage, MediaRole, WsVideoCodec, WsVideoHeader};
use er_proto::peer::PeerMessage;
use er_server::{app, AppState};
use futures_util::{SinkExt, StreamExt};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn start_router() -> (AppState, String) {
    let state = support::state().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
    let addr = listener.local_addr().expect("addr");
    let router = app(state.clone());
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (state, format!("ws://{addr}"))
}

async fn open_bridge(base: &str, session: SessionId, token: &str) -> Socket {
    let url = format!("{base}/api/v1/sessions/{session}/media");
    let mut request = url.into_client_request().expect("request");
    request.headers_mut().insert(
        "authorization",
        HeaderValue::from_str(&format!("Bearer {token}")).expect("token header"),
    );
    let (socket, _response) = tokio::time::timeout(Duration::from_secs(5), connect_async(request))
        .await
        .expect("connect timeout")
        .expect("connect");
    socket
}

async fn send_join(
    socket: &mut Socket,
    session: SessionId,
    device: DeviceId,
    token: &str,
    role: MediaRole,
) -> MediaBridgeMessage {
    socket
        .send(Message::Binary(
            MediaBridgeMessage::Join {
                device_id: device,
                device_token: token.to_string(),
                session_id: session,
                role,
                protocol_version: er_core::version::PROTOCOL_VERSION,
            }
            .encode()
            .expect("join"),
        ))
        .await
        .expect("send join");
    read_bridge_message(socket).await
}

async fn read_bridge_message(socket: &mut Socket) -> MediaBridgeMessage {
    match tokio::time::timeout(Duration::from_secs(5), socket.next()).await {
        Ok(Some(Ok(Message::Binary(bytes)))) => {
            let frame = Frame::decode(Bytes::copy_from_slice(&bytes)).expect("frame");
            assert_eq!(
                frame.kind,
                FrameKind::Signal,
                "expected a bridge message, got a frame of kind {:?}",
                frame.kind
            );
            serde_json::from_slice(&frame.payload).expect("bridge message")
        }
        other => panic!("unexpected websocket read: {other:?}"),
    }
}

async fn recv_forwarded(socket: &mut Socket) -> Frame {
    loop {
        match tokio::time::timeout(Duration::from_secs(5), socket.next()).await {
            Ok(Some(Ok(Message::Binary(bytes)))) => {
                let frame = Frame::decode(Bytes::copy_from_slice(&bytes)).expect("frame");
                if frame.kind == FrameKind::Signal {
                    // A bridge-level error would otherwise look like silence.
                    if let Ok(message) =
                        serde_json::from_slice::<MediaBridgeMessage>(&frame.payload)
                    {
                        panic!("bridge error instead of a forwarded frame: {message:?}");
                    }
                    continue;
                }
                return frame;
            }
            other => panic!("unexpected websocket read: {other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn video_and_input_cross_the_bridge_and_are_counted() {
    let (state, base) = start_router().await;
    let router = support::router(&state);
    let owner = support::register_user(&router, "bridge@example.com").await;
    let host =
        support::register_device(&router, &owner.access_token, "host", Platform::Macos).await;
    let controller =
        support::register_device(&router, &owner.access_token, "chrome", Platform::Web).await;

    let (status, body) =
        support::create_session(&router, &controller.device_token, &host.device, "control").await;
    assert_eq!(
        status,
        axum::http::StatusCode::CREATED,
        "create session: {body}"
    );
    let session = support::session_from(body);
    assert_eq!(session.state, SessionState::Pending);

    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{}/approve", session.id),
            Some(&host.device_token),
            Some(serde_json::json!({"pin": null})),
        ),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "approve: {body}");

    let mut host_socket = open_bridge(&base, session.id, &host.device_token).await;
    match send_join(
        &mut host_socket,
        session.id,
        host.device.id,
        &host.device_token,
        MediaRole::Host,
    )
    .await
    {
        MediaBridgeMessage::Joined {
            peer_present, role, ..
        } => {
            assert_eq!(role, MediaRole::Host);
            assert!(!peer_present, "the browser has not joined yet");
        }
        other => panic!("expected joined, got {other:?}"),
    }

    let mut controller_socket = open_bridge(&base, session.id, &controller.device_token).await;
    match send_join(
        &mut controller_socket,
        session.id,
        controller.device.id,
        &controller.device_token,
        MediaRole::Controller,
    )
    .await
    {
        MediaBridgeMessage::Joined {
            peer_present, role, ..
        } => {
            assert_eq!(role, MediaRole::Controller);
            assert!(peer_present, "the host is already in the room");
        }
        other => panic!("expected joined, got {other:?}"),
    }

    // Host publishes one real fallback frame.
    let header = WsVideoHeader::new(0, true, 12_345, WsVideoCodec::AvcAnnexB);
    let payload = header.encode(&[0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1e]);
    let encoded = Frame::new(FrameKind::Video, payload.clone())
        .encode()
        .expect("frame");
    host_socket
        .send(Message::Binary(encoded.to_vec()))
        .await
        .expect("send video");

    let forwarded = recv_forwarded(&mut controller_socket).await;
    assert_eq!(forwarded.kind, FrameKind::Video);
    assert_eq!(
        forwarded.payload.as_ref(),
        payload.as_slice(),
        "the frame must arrive intact"
    );
    let (parsed, data) = WsVideoHeader::decode(&forwarded.payload).expect("header");
    assert_eq!(parsed.frame_id, 0);
    assert!(parsed.keyframe);
    assert_eq!(data, &[0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1e]);

    // Browser sends one input event; it must reach the host unchanged.
    let input = PeerMessage::Input {
        event: InputEvent::PointerMove {
            x: 0.25,
            y: 0.75,
            absolute: true,
            display: 0,
        },
    };
    let control = Frame::new(FrameKind::Control, input.encode().expect("encode"))
        .encode()
        .expect("frame");
    controller_socket
        .send(Message::Binary(control.to_vec()))
        .await
        .expect("send input");
    let received = recv_forwarded(&mut host_socket).await;
    assert_eq!(received.kind, FrameKind::Control);
    match PeerMessage::decode(&received.payload).expect("peer message") {
        PeerMessage::Input {
            event: InputEvent::PointerMove { x, y, absolute, .. },
        } => {
            assert!((x - 0.25).abs() < 1e-6);
            assert!((y - 0.75).abs() < 1e-6);
            assert!(absolute);
        }
        other => panic!("expected an input event, got {}", other.name()),
    }

    // A controller may not publish video: the bridge must refuse, not relay.
    let forged = Frame::new(FrameKind::Video, header.encode(b"forged"))
        .encode()
        .expect("frame");
    controller_socket
        .send(Message::Binary(forged.to_vec()))
        .await
        .expect("send forged video");
    match read_bridge_message(&mut controller_socket).await {
        MediaBridgeMessage::Error { code, fatal, .. } => {
            assert_eq!(code, er_core::error::ErrorCode::SessionPermissionDenied);
            assert!(!fatal, "the socket stays usable after a refused frame");
        }
        other => panic!("expected a permission error, got {other:?}"),
    }

    // Counters come from the traffic above, through the real endpoint.
    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/sessions/{}/media/stats", session.id),
            Some(&controller.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "stats: {body}");
    assert_eq!(body["stats"]["video_frames"], 1);
    assert_eq!(body["stats"]["keyframes"], 1);
    assert_eq!(body["stats"]["input_events"], 1);
    assert_eq!(body["host_connected"], true);
    assert_eq!(body["controller_connected"], true);

    // A device that is not part of the session cannot read the counters.
    let stranger =
        support::register_device(&router, &owner.access_token, "stranger", Platform::Linux).await;
    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/sessions/{}/media/stats", session.id),
            Some(&stranger.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(
        status,
        axum::http::StatusCode::FORBIDDEN,
        "stranger: {body}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pending_session_cannot_open_the_bridge() {
    let (state, base) = start_router().await;
    let router = support::router(&state);
    let owner = support::register_user(&router, "pending@example.com").await;
    let host =
        support::register_device(&router, &owner.access_token, "host", Platform::Macos).await;
    let controller =
        support::register_device(&router, &owner.access_token, "chrome", Platform::Web).await;
    let (status, body) =
        support::create_session(&router, &controller.device_token, &host.device, "control").await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "{body}");
    let session = support::session_from(body);

    let mut socket = open_bridge(&base, session.id, &host.device_token).await;
    match send_join(
        &mut socket,
        session.id,
        host.device.id,
        &host.device_token,
        MediaRole::Host,
    )
    .await
    {
        MediaBridgeMessage::Error {
            code,
            fatal,
            message,
        } => {
            assert_eq!(code, er_core::error::ErrorCode::SessionPermissionDenied);
            assert!(fatal);
            assert!(
                message.contains("pending"),
                "the reason must name the state: {message}"
            );
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}
