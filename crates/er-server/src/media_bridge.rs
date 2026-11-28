//! WebSocket media bridge for browser controllers.
//!
//! A browser cannot open the UDP peer session, so the host publishes its
//! encoded frames to this bridge and the browser subscribes to the same room.
//! The bridge is deliberately dumb: it authenticates both sides, pairs them per
//! session, forwards opaque framing containers untouched, and counts what it
//! forwarded so a test (and the diagnostics page) can tell real traffic from a
//! rendered placeholder.
//!
//! Wire format on the socket (see er_proto::media_ws):
//! * first message: MediaBridgeMessage::Join (device token inside, because a
//!   browser cannot set Authorization on a WebSocket upgrade),
//! * then: er_proto::framing::Frame containers, kind Video (host -> browser) or
//!   kind Control carrying er_proto::peer::PeerMessage (both directions),
//! * MediaBridgeMessage::Bye / socket close ends the room membership.

use crate::auth;
use crate::db::{self, DeviceRecord};
use crate::error::ApiError;
use crate::routes::parse_session_id;
use crate::state::AppState;
use crate::util::now_ms;
use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Json;
use er_core::error::{EasyRemoteError, ErrorCode};
use er_core::ids::SessionId;
use er_proto::framing::{Frame, FrameKind};
use er_proto::media_ws::{MediaBridgeMessage, MediaRole, WsVideoHeader};
use er_proto::peer::PeerMessage;
use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc::{self, UnboundedSender};

/// How long a fresh socket may take to send its Join message.
const JOIN_TIMEOUT: Duration = Duration::from_secs(10);
/// An empty room is dropped after this long so a long-lived server does not
/// accumulate one entry per session ever bridged.
const EMPTY_ROOM_TTL_MS: i64 = 60 * 60 * 1000;

/// Counters for one bridged session. Every field comes from traffic the bridge
/// actually saw; nothing here is estimated.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaBridgeStats {
    pub host_joined: u64,
    pub controller_joined: u64,
    pub video_frames: u64,
    pub video_bytes: u64,
    pub keyframes: u64,
    pub input_events: u64,
    pub control_messages: u64,
    /// Frames the bridge could not deliver because the other side was absent.
    pub dropped_no_peer: u64,
    pub rejected_joins: u64,
    pub malformed_frames: u64,
}

struct PeerSlot {
    tx: UnboundedSender<Vec<u8>>,
}

#[derive(Default)]
struct Room {
    host: Option<PeerSlot>,
    controller: Option<PeerSlot>,
    stats: MediaBridgeStats,
    last_activity_ms: i64,
}

/// Registry of bridged sessions. Cheap to clone through an Arc in AppState.
#[derive(Default)]
pub struct MediaBridge {
    rooms: Mutex<HashMap<SessionId, Room>>,
}

/// Removes a peer from its room when the socket task ends.
pub struct MediaBridgeLease {
    bridge: Arc<MediaBridge>,
    session_id: SessionId,
    role: MediaRole,
}

impl Drop for MediaBridgeLease {
    fn drop(&mut self) {
        if let Ok(mut rooms) = self.bridge.rooms.lock() {
            if let Some(room) = rooms.get_mut(&self.session_id) {
                match self.role {
                    MediaRole::Host => room.host = None,
                    MediaRole::Controller => room.controller = None,
                }
                room.last_activity_ms = now_ms();
            }
        }
    }
}

impl MediaBridge {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register one side of a session. Fails when that role is already taken by
    /// another socket, so two tabs cannot silently share a controller slot.
    pub fn join(
        self: &Arc<Self>,
        session_id: SessionId,
        role: MediaRole,
        tx: UnboundedSender<Vec<u8>>,
    ) -> Result<(MediaBridgeLease, bool), EasyRemoteError> {
        let now = now_ms();
        let mut rooms = self.rooms.lock().map_err(|_| {
            EasyRemoteError::new(ErrorCode::InternalError, "media bridge registry is poisoned")
        })?;
        rooms.retain(|_, room| {
            (room.host.is_some() || room.controller.is_some())
                || now.saturating_sub(room.last_activity_ms) < EMPTY_ROOM_TTL_MS
        });
        let room = rooms.entry(session_id).or_default();
        let slot = PeerSlot { tx };
        let peer_present = match role {
            MediaRole::Host => {
                if room.host.is_some() {
                    room.stats.rejected_joins += 1;
                    return Err(EasyRemoteError::new(
                        ErrorCode::SessionAlreadyActive,
                        "another host socket already owns this session's media bridge",
                    ));
                }
                let present = room.controller.is_some();
                room.host = Some(slot);
                room.stats.host_joined += 1;
                present
            }
            MediaRole::Controller => {
                if room.controller.is_some() {
                    room.stats.rejected_joins += 1;
                    return Err(EasyRemoteError::new(
                        ErrorCode::SessionAlreadyActive,
                        "another controller socket already owns this session's media bridge",
                    ));
                }
                let present = room.host.is_some();
                room.controller = Some(slot);
                room.stats.controller_joined += 1;
                present
            }
        };
        room.last_activity_ms = now;
        Ok((
            MediaBridgeLease { bridge: Arc::clone(self), session_id, role },
            peer_present,
        ))
    }

    /// Forward one already-validated frame to the other side of the room.
    fn forward(&self, session_id: SessionId, from: MediaRole, payload: Vec<u8>, kind: FrameKind) {
        let mut rooms = match self.rooms.lock() {
            Ok(rooms) => rooms,
            Err(_) => return,
        };
        let Some(room) = rooms.get_mut(&session_id) else {
            return;
        };
        room.last_activity_ms = now_ms();
        match kind {
            FrameKind::Video => {
                room.stats.video_frames += 1;
                room.stats.video_bytes += payload.len() as u64;
                let keyframe = Frame::decode(Bytes::copy_from_slice(&payload))
                    .ok()
                    .and_then(|frame| {
                        WsVideoHeader::decode(&frame.payload).ok().map(|(header, _)| header)
                    })
                    .map(|header| header.keyframe)
                    .unwrap_or(false);
                if keyframe {
                    room.stats.keyframes += 1;
                }
            }
            FrameKind::Control => {
                room.stats.control_messages += 1;
                if let Ok(frame) = Frame::decode(Bytes::copy_from_slice(&payload)) {
                    if let Ok(PeerMessage::Input { .. }) = PeerMessage::decode(&frame.payload) {
                        room.stats.input_events += 1;
                    }
                }
            }
            _ => {}
        }
        let target = match from {
            MediaRole::Host => room.controller.as_ref(),
            MediaRole::Controller => room.host.as_ref(),
        };
        match target {
            Some(slot) => {
                if slot.tx.send(payload).is_err() {
                    room.stats.dropped_no_peer += 1;
                }
            }
            None => room.stats.dropped_no_peer += 1,
        }
    }

    fn record_rejected(&self, session_id: SessionId) {
        if let Ok(mut rooms) = self.rooms.lock() {
            rooms.entry(session_id).or_default().stats.rejected_joins += 1;
        }
    }

    fn record_malformed(&self, session_id: SessionId) {
        if let Ok(mut rooms) = self.rooms.lock() {
            rooms.entry(session_id).or_default().stats.malformed_frames += 1;
        }
    }

    /// Stats for one session; zeroed when it was never bridged.
    pub fn stats(&self, session_id: SessionId) -> MediaBridgeStats {
        self.rooms
            .lock()
            .ok()
            .and_then(|rooms| rooms.get(&session_id).map(|room| room.stats))
            .unwrap_or_default()
    }

    pub fn has_host(&self, session_id: SessionId) -> bool {
        self.rooms
            .lock()
            .ok()
            .and_then(|rooms| rooms.get(&session_id).map(|room| room.host.is_some()))
            .unwrap_or(false)
    }

    pub fn has_controller(&self, session_id: SessionId) -> bool {
        self.rooms
            .lock()
            .ok()
            .and_then(|rooms| rooms.get(&session_id).map(|room| room.controller.is_some()))
            .unwrap_or(false)
    }
}

/// Response body of the stats endpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaBridgeStatsDto {
    pub session_id: SessionId,
    pub stats: MediaBridgeStats,
    pub host_connected: bool,
    pub controller_connected: bool,
}

/// HTTP entry point: upgrade, then join the room.
pub async fn handler(
    State(state): State<AppState>,
    Path(raw_session): Path<String>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let session_id = match parse_session_id(&raw_session) {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    // Browsers cannot attach headers; the Join message carries the device token
    // instead, and the origin must still be one of the configured console
    // origins so an arbitrary page cannot open the socket silently.
    let authenticated = if headers.contains_key(axum::http::header::ORIGIN) {
        if !crate::ws::origin_allowed(&state, &headers) {
            return ApiError::new(
                ErrorCode::AuthForbidden,
                "origin is not allowed on the media bridge",
            )
            .into_response();
        }
        None
    } else {
        match auth::authenticate(&state, &headers).await {
            Ok(ctx) => match ctx.device {
                Some(device) => Some(device),
                None => {
                    return ApiError::new(
                        ErrorCode::AuthForbidden,
                        "the media bridge requires a device token",
                    )
                    .into_response()
                }
            },
            Err(err) => return ApiError::from(err).into_response(),
        }
    };
    ws.on_upgrade(move |socket| serve(state, session_id, authenticated, socket))
}

async fn serve(
    state: AppState,
    session_id: SessionId,
    authenticated: Option<DeviceRecord>,
    socket: WebSocket,
) {
    let (mut sink, mut stream) = socket.split();
    let join = match tokio::time::timeout(JOIN_TIMEOUT, read_join(&mut stream)).await {
        Ok(Ok(join)) => join,
        Ok(Err(err)) => {
            send_error(&mut sink, err.code, &err.message, true).await;
            let _ = sink.close().await;
            return;
        }
        Err(_) => {
            send_error(
                &mut sink,
                ErrorCode::AuthTokenInvalid,
                "the media bridge join timed out",
                true,
            )
            .await;
            let _ = sink.close().await;
            return;
        }
    };

    let (device_id, device_token, role) = match join {
        MediaBridgeMessage::Join { device_id, device_token, role, .. } => {
            (device_id, device_token, role)
        }
        _ => {
            send_error(
                &mut sink,
                ErrorCode::SessionVersionMismatch,
                "the first media bridge message must be a join",
                true,
            )
            .await;
            let _ = sink.close().await;
            return;
        }
    };

    if let Some(expected) = authenticated.as_ref() {
        if expected.id != device_id {
            send_error(
                &mut sink,
                ErrorCode::AuthTokenInvalid,
                "join device does not match the authenticated device",
                true,
            )
            .await;
            let _ = sink.close().await;
            return;
        }
    }
    // The Join token is the credential for browser sockets; verifying it in both
    // cases keeps one code path and re-checks the credential even behind a proxy.
    let device = match auth::verify_device_token(&state, device_id, &device_token).await {
        Ok(device) => device,
        Err(err) => {
            send_error(&mut sink, err.code, &err.message, true).await;
            let _ = sink.close().await;
            return;
        }
    };

    match authorize_session(&state, session_id, &device, role).await {
        Ok(()) => {}
        Err(err) => {
            state.media.record_rejected(session_id);
            send_error(&mut sink, err.code, &err.message, true).await;
            let _ = sink.close().await;
            return;
        }
    }

    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let (lease, peer_present) = match state.media.join(session_id, role, tx) {
        Ok(value) => value,
        Err(err) => {
            send_error(&mut sink, err.code, &err.message, true).await;
            let _ = sink.close().await;
            return;
        }
    };
    let joined = MediaBridgeMessage::Joined { session_id, role, peer_present };
    match joined.encode() {
        Ok(payload) => {
            if sink.send(Message::Binary(payload)).await.is_err() {
                return;
            }
        }
        Err(err) => {
            tracing::warn!(error = %err.message, "cannot encode the bridge joined message");
            return;
        }
    }
    crate::service::record_audit(
        &state,
        match role {
            MediaRole::Host => "media.host.join",
            MediaRole::Controller => "media.controller.join",
        },
        Some(device.user_id),
        Some(device.id),
        Some(session_id.to_string()),
        None,
        None,
    )
    .await;

    loop {
        tokio::select! {
            outgoing = rx.recv() => {
                match outgoing {
                    Some(payload) => {
                        if sink.send(Message::Binary(payload)).await.is_err() {
                            break;
                        }
                    }
                    None => break,
                }
            }
            incoming = stream.next() => {
                match incoming {
                    Some(Ok(Message::Binary(bytes))) => {
                        if handle_inbound(&state, session_id, role, &bytes, &mut sink).await {
                            continue;
                        }
                        break;
                    }
                    Some(Ok(Message::Text(text))) => {
                        // Text is only used for the bridge handshake; anything
                        // else is a protocol error on a binary channel.
                        if let Ok(MediaBridgeMessage::Bye { reason }) =
                            serde_json::from_str::<MediaBridgeMessage>(&text)
                        {
                            tracing::debug!(%reason, "media bridge bye");
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => {}
                    Some(Err(err)) => {
                        tracing::debug!(error = %err, "media bridge read failed");
                        break;
                    }
                }
            }
        }
    }
    drop(lease);
    let _ = sink.close().await;
}

/// Returns false when the socket must close.
async fn handle_inbound(
    state: &AppState,
    session_id: SessionId,
    role: MediaRole,
    bytes: &[u8],
    sink: &mut SplitSink<WebSocket, Message>,
) -> bool {
    let frame = match Frame::decode(Bytes::copy_from_slice(bytes)) {
        Ok(frame) => frame,
        Err(err) => {
            state.media.record_malformed(session_id);
            tracing::debug!(error = %err.message, "media bridge dropped a malformed frame");
            return true;
        }
    };
    match frame.kind {
        FrameKind::Video if role != MediaRole::Host => {
            // A controller never publishes video: refuse to relay it rather than
            // handing the browser a frame some other client forged.
            send_error(
                sink,
                ErrorCode::SessionPermissionDenied,
                "only the host may publish video on the media bridge",
                false,
            )
            .await;
            true
        }
        FrameKind::Video | FrameKind::Control => {
            state.media.forward(session_id, role, bytes.to_vec(), frame.kind);
            true
        }
        FrameKind::Signal => match serde_json::from_slice::<MediaBridgeMessage>(&frame.payload) {
            Ok(MediaBridgeMessage::Bye { .. }) => false,
            _ => true,
        },
        _ => true,
    }
}

async fn read_join(
    stream: &mut futures_util::stream::SplitStream<WebSocket>,
) -> Result<MediaBridgeMessage, EasyRemoteError> {
    loop {
        match stream.next().await {
            Some(Ok(Message::Binary(bytes))) => match MediaBridgeMessage::decode(&bytes) {
                Ok(message) => return Ok(message),
                Err(err) => return Err(err),
            },
            Some(Ok(Message::Text(text))) => match serde_json::from_str::<MediaBridgeMessage>(&text)
            {
                Ok(message) => return Ok(message),
                Err(err) => {
                    return Err(EasyRemoteError::new(
                        ErrorCode::SessionVersionMismatch,
                        "malformed media bridge join",
                    )
                    .with_detail(err.to_string()))
                }
            },
            Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => continue,
            Some(Ok(Message::Close(_))) | None => {
                return Err(EasyRemoteError::new(
                    ErrorCode::AuthTokenInvalid,
                    "the media bridge closed before the join",
                ))
            }
            Some(Err(err)) => {
                return Err(EasyRemoteError::new(
                    ErrorCode::NetNoCandidatePair,
                    "media bridge transport failure",
                )
                .with_detail(err.to_string()))
            }
        }
    }
}

async fn authorize_session(
    state: &AppState,
    session_id: SessionId,
    device: &DeviceRecord,
    role: MediaRole,
) -> Result<(), EasyRemoteError> {
    let record = state
        .db
        .call_domain(move |conn| Ok(db::find_session(conn, session_id)?))
        .await?
        .ok_or_else(|| {
            EasyRemoteError::new(ErrorCode::SessionNotFound, "unknown session for the media bridge")
        })?;
    match role {
        MediaRole::Host if record.host_device_id != device.id => {
            return Err(EasyRemoteError::new(
                ErrorCode::SessionPermissionDenied,
                "this device is not the host of the session",
            ))
        }
        MediaRole::Controller if record.controller_device_id != device.id => {
            return Err(EasyRemoteError::new(
                ErrorCode::SessionPermissionDenied,
                "this device is not the controller of the session",
            ))
        }
        _ => {}
    }
    // Media may only flow for a session the host already approved.
    match record.state.as_str() {
        "approved" | "active" => Ok(()),
        other => Err(EasyRemoteError::new(
            ErrorCode::SessionPermissionDenied,
            format!("the session is {other}; media requires an approved session"),
        )),
    }
}

async fn send_error(
    sink: &mut SplitSink<WebSocket, Message>,
    code: ErrorCode,
    message: &str,
    fatal: bool,
) {
    let payload = MediaBridgeMessage::Error {
        code,
        message: message.to_string(),
        fatal,
    }
    .encode();
    if let Ok(payload) = payload {
        let _ = sink.send(Message::Binary(payload)).await;
    }
}

/// Stats for one session, authenticated as one of its two devices.
pub async fn stats_handler(
    State(state): State<AppState>,
    Path(raw_session): Path<String>,
    headers: HeaderMap,
) -> Result<Json<MediaBridgeStatsDto>, ApiError> {
    let session_id = parse_session_id(&raw_session)?;
    let ctx = auth::authenticate(&state, &headers).await?;
    let device = ctx.require_device()?.clone();
    let record = state
        .db
        .call_domain(move |conn| Ok(db::find_session(conn, session_id)?))
        .await?
        .ok_or_else(|| {
            ApiError::new(ErrorCode::SessionNotFound, "unknown session for the media bridge")
        })?;
    if record.host_device_id != device.id && record.controller_device_id != device.id {
        return Err(ApiError::new(
            ErrorCode::SessionPermissionDenied,
            "this device is not part of the session",
        ));
    }
    Ok(Json(MediaBridgeStatsDto {
        session_id,
        stats: state.media.stats(session_id),
        host_connected: state.media.has_host(session_id),
        controller_connected: state.media.has_controller(session_id),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bridge() -> Arc<MediaBridge> {
        Arc::new(MediaBridge::new())
    }

    fn video_payload(frame_id: u32, keyframe: bool) -> Vec<u8> {
        let header = WsVideoHeader::new(frame_id, keyframe, 0, er_proto::media_ws::WsVideoCodec::AvcAnnexB);
        Frame::new(FrameKind::Video, header.encode(b"data")).encode().unwrap().to_vec()
    }

    #[test]
    fn forwarding_reaches_the_other_side_and_counts() {
        let bridge = bridge();
        let session = SessionId::generate();
        let (host_tx, mut host_rx) = mpsc::unbounded_channel();
        let (controller_tx, mut controller_rx) = mpsc::unbounded_channel();
        let (_host, host_peer) =
            bridge.join(session, MediaRole::Host, host_tx).unwrap();
        assert!(!host_peer, "the controller has not joined yet");
        let (_controller, controller_peer) = bridge
            .join(session, MediaRole::Controller, DeviceId::generate(), controller_tx)
            .unwrap();
        assert!(controller_peer, "the host was already present");

        bridge.forward(session, MediaRole::Host, video_payload(1, true), FrameKind::Video);
        let delivered = controller_rx.try_recv().expect("controller receives the frame");
        let frame = Frame::decode(Bytes::from(delivered)).expect("frame");
        let (header, data) = WsVideoHeader::decode(&frame.payload).expect("header");
        assert_eq!(header.frame_id, 1);
        assert!(header.keyframe);
        assert_eq!(data, b"data");

        let stats = bridge.stats(session);
        assert_eq!(stats.video_frames, 1);
        assert_eq!(stats.keyframes, 1);
        assert_eq!(stats.host_joined, 1);
        assert_eq!(stats.controller_joined, 1);
        assert_eq!(stats.dropped_no_peer, 0);
        assert!(host_rx.try_recv().is_err(), "the host does not receive its own frames");
    }

    #[test]
    fn input_from_the_controller_is_counted_and_forwarded() {
        let bridge = bridge();
        let session = SessionId::generate();
        let (host_tx, mut host_rx) = mpsc::unbounded_channel();
        let (controller_tx, _controller_rx) = mpsc::unbounded_channel();
        let (_h, _) = bridge.join(session, MediaRole::Host, host_tx).unwrap();
        let (_c, _) = bridge
            .join(session, MediaRole::Controller, DeviceId::generate(), controller_tx)
            .unwrap();
        let input = PeerMessage::Input {
            event: er_proto::input::InputEvent::PointerMove {
                x: 0.5,
                y: 0.25,
                absolute: true,
                display: 0,
            },
        };
        let payload = Frame::new(FrameKind::Control, input.encode().unwrap())
            .encode()
            .unwrap()
            .to_vec();
        bridge.forward(session, MediaRole::Controller, payload, FrameKind::Control);
        assert!(host_rx.try_recv().is_ok(), "the host receives the input event");
        assert_eq!(bridge.stats(session).input_events, 1);
        assert_eq!(bridge.stats(session).control_messages, 1);
    }

    #[test]
    fn a_second_socket_in_the_same_role_is_rejected() {
        let bridge = bridge();
        let session = SessionId::generate();
        let (first, _rx) = mpsc::unbounded_channel();
        let (_lease, _) =
            bridge.join(session, MediaRole::Host, first).unwrap();
        let (second, _rx2) = mpsc::unbounded_channel();
        let err = match bridge.join(session, MediaRole::Host, second) {
            Ok(_) => panic!("the host slot is taken"),
            Err(err) => err,
        };
        assert_eq!(err.code, ErrorCode::SessionAlreadyActive);
        assert_eq!(bridge.stats(session).rejected_joins, 1);
    }

    #[test]
    fn dropping_the_lease_frees_the_slot_and_keeps_the_counters() {
        let bridge = bridge();
        let session = SessionId::generate();
        let (tx, _rx) = mpsc::unbounded_channel();
        let (lease, _) = bridge.join(session, MediaRole::Host, tx).unwrap();
        assert!(bridge.has_host(session));
        bridge.forward(session, MediaRole::Host, video_payload(1, false), FrameKind::Video);
        drop(lease);
        assert!(!bridge.has_host(session));
        assert_eq!(
            bridge.stats(session).video_frames,
            1,
            "counters survive the socket so a late reader still sees real traffic"
        );
        let (tx, _rx) = mpsc::unbounded_channel();
        assert!(bridge.join(session, MediaRole::Host, tx).is_ok());
    }

    #[test]
    fn frames_without_a_peer_are_counted_as_dropped() {
        let bridge = bridge();
        let session = SessionId::generate();
        let (tx, _rx) = mpsc::unbounded_channel();
        let (_lease, _) = bridge.join(session, MediaRole::Host, tx).unwrap();
        bridge.forward(session, MediaRole::Host, video_payload(1, true), FrameKind::Video);
        let stats = bridge.stats(session);
        assert_eq!(stats.dropped_no_peer, 1);
        assert_eq!(stats.video_frames, 1, "the frame was still observed by the bridge");
    }
}
