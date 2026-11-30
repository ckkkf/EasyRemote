//! WebSocket media fallback for transports that cannot carry UDP.
//!
//! A browser controller has no UDP socket, so video travels inside the reliable
//! WebSocket in crate::framing containers of kind Video, each prefixed with the
//! er_proto::media_ws header (frame id, keyframe flag, capture timestamp).
//!
//! Two properties matter and are enforced here rather than in the callers:
//!
//! * the reliable channel also carries input, clipboard and files, so video must
//!   never be able to fill it. [WsMediaChannel] reserves bytes before queueing a
//!   frame against a hard in-flight ceiling; a frame that would exceed it is
//!   dropped and counted instead of delaying input;
//! * a fallback frame must never be confused with a UDP fragment, which is why
//!   the payload always starts with the er_proto::media_ws header.
//!
//! [MediaBridgeHost] is the host-side client of the server media bridge: it
//! joins the bridge socket, pumps encoded frames out and control messages in.

use crate::session::SessionHandle;
use bytes::Bytes;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::{DeviceId, SessionId};
use er_proto::framing::{Frame, FrameKind};
use er_proto::media_ws::{MediaBridgeMessage, MediaRole, WsVideoCodec, WsVideoHeader, HEADER_LEN};
use er_proto::peer::PeerMessage;
use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

/// Ceiling for the in-flight video bytes of one fallback session.
///
/// Two MiB is roughly two seconds of a 8 Mbit/s stream: enough to absorb a
/// scheduling hiccup without letting video push input behind a multi-second
/// backlog on the same socket.
pub const DEFAULT_MAX_INFLIGHT_BYTES: usize = 2 * 1024 * 1024;

const BRIDGE_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const BRIDGE_CHANNEL_CAPACITY: usize = 64;

/// Whether the session uses the WebSocket media fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WsMediaConfig {
    /// Off unless the caller asks for it (a web peer turns it on).
    pub enabled: bool,
    pub max_inflight_bytes: usize,
}

impl Default for WsMediaConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            max_inflight_bytes: DEFAULT_MAX_INFLIGHT_BYTES,
        }
    }
}

impl WsMediaConfig {
    pub fn enabled() -> Self {
        Self {
            enabled: true,
            ..Self::default()
        }
    }

    pub fn with_limit(max_inflight_bytes: usize) -> Self {
        Self {
            enabled: true,
            max_inflight_bytes: max_inflight_bytes.max(HEADER_LEN),
        }
    }
}

/// Counters exposed to the diagnostics page and to tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WsMediaStats {
    pub frames_queued: u64,
    pub frames_dropped_backpressure: u64,
    pub frames_dropped_disabled: u64,
    pub bytes_queued: u64,
    pub keyframes_queued: u64,
    /// Bytes queued but not yet written to the socket.
    pub inflight_bytes: u64,
    pub bytes_released: u64,
}

/// Why a frame was or was not queued.
#[derive(Debug)]
pub enum WsMediaSendOutcome {
    Queued(EncodedWsVideo),
    /// The in-flight ceiling would have been exceeded; the frame was dropped.
    Backpressure,
    /// The fallback is configured off.
    Disabled,
}

/// Outcome of handing one frame to an owned transport.
///
/// Carries only metadata: the payload has already been given to the socket, so
/// returning it again would suggest it is still the caller's to reuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WsMediaSend {
    Queued {
        frame_id: u32,
        accounted_bytes: usize,
    },
    Backpressure,
    Disabled,
}

impl WsMediaSend {
    pub fn is_queued(self) -> bool {
        matches!(self, WsMediaSend::Queued { .. })
    }
}

/// A payload that already reserved its bytes in the channel budget.
#[derive(Debug)]
pub struct EncodedWsVideo {
    /// Header + access unit, ready to become a FrameKind::Video payload.
    pub payload: Vec<u8>,
    pub frame_id: u32,
    /// Bytes the channel charged for this frame; release them once written.
    pub accounted_bytes: usize,
}

impl EncodedWsVideo {
    pub fn into_frame(self) -> Frame {
        Frame::new(FrameKind::Video, self.payload)
    }
}

/// Byte budget + frame numbering for one fallback video stream.
#[derive(Debug)]
pub struct WsMediaChannel {
    config: WsMediaConfig,
    inflight: AtomicUsize,
    next_frame_id: AtomicU32,
    frames_queued: AtomicU64,
    dropped_backpressure: AtomicU64,
    dropped_disabled: AtomicU64,
    bytes_queued: AtomicU64,
    bytes_released: AtomicU64,
    keyframes_queued: AtomicU64,
}

impl WsMediaChannel {
    pub fn new(config: WsMediaConfig) -> Self {
        Self {
            config,
            inflight: AtomicUsize::new(0),
            next_frame_id: AtomicU32::new(0),
            frames_queued: AtomicU64::new(0),
            dropped_backpressure: AtomicU64::new(0),
            dropped_disabled: AtomicU64::new(0),
            bytes_queued: AtomicU64::new(0),
            bytes_released: AtomicU64::new(0),
            keyframes_queued: AtomicU64::new(0),
        }
    }

    pub fn enabled(&self) -> bool {
        self.config.enabled
    }

    pub fn limit(&self) -> usize {
        self.config.max_inflight_bytes
    }

    /// Reserve one frame against the in-flight ceiling.
    ///
    /// A frame larger than the whole ceiling is refused rather than admitted:
    /// that would block the channel for a frame nobody can render in time.
    pub fn try_encode(
        &self,
        data: &[u8],
        keyframe: bool,
        timestamp_us: u64,
        codec: WsVideoCodec,
    ) -> WsMediaSendOutcome {
        if !self.config.enabled {
            self.dropped_disabled.fetch_add(1, Ordering::Relaxed);
            return WsMediaSendOutcome::Disabled;
        }
        let accounted = HEADER_LEN + data.len();
        if accounted > self.config.max_inflight_bytes {
            self.dropped_backpressure.fetch_add(1, Ordering::Relaxed);
            return WsMediaSendOutcome::Backpressure;
        }
        let mut current = self.inflight.load(Ordering::Relaxed);
        loop {
            if current + accounted > self.config.max_inflight_bytes {
                self.dropped_backpressure.fetch_add(1, Ordering::Relaxed);
                return WsMediaSendOutcome::Backpressure;
            }
            match self.inflight.compare_exchange_weak(
                current,
                current + accounted,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(observed) => current = observed,
            }
        }
        let frame_id = self.next_frame_id.fetch_add(1, Ordering::Relaxed);
        self.frames_queued.fetch_add(1, Ordering::Relaxed);
        self.bytes_queued
            .fetch_add(accounted as u64, Ordering::Relaxed);
        if keyframe {
            self.keyframes_queued.fetch_add(1, Ordering::Relaxed);
        }
        let header = WsVideoHeader::new(frame_id, keyframe, timestamp_us, codec);
        WsMediaSendOutcome::Queued(EncodedWsVideo {
            payload: header.encode(data),
            frame_id,
            accounted_bytes: accounted,
        })
    }

    /// Give back the bytes of a frame that reached (or left) the socket.
    pub fn release(&self, accounted_bytes: usize) {
        let previous = self.inflight.fetch_sub(accounted_bytes, Ordering::AcqRel);
        debug_assert!(
            previous >= accounted_bytes,
            "released more ws-media bytes than were reserved"
        );
        self.bytes_released
            .fetch_add(accounted_bytes as u64, Ordering::Relaxed);
    }

    pub fn stats(&self) -> WsMediaStats {
        WsMediaStats {
            frames_queued: self.frames_queued.load(Ordering::Relaxed),
            frames_dropped_backpressure: self.dropped_backpressure.load(Ordering::Relaxed),
            frames_dropped_disabled: self.dropped_disabled.load(Ordering::Relaxed),
            bytes_queued: self.bytes_queued.load(Ordering::Relaxed),
            keyframes_queued: self.keyframes_queued.load(Ordering::Relaxed),
            inflight_bytes: self.inflight.load(Ordering::Relaxed) as u64,
            bytes_released: self.bytes_released.load(Ordering::Relaxed),
        }
    }
}

/// Encode one access unit for the fallback channel of an established session.
///
/// The frame still travels through the reliable control stream, so input and
/// video share one ordered channel; the budget is what keeps that fair.
impl SessionHandle {
    pub fn ws_media_stats(&self) -> WsMediaStats {
        self.ws_media.stats()
    }

    pub async fn send_video_ws(
        &self,
        data: &[u8],
        keyframe: bool,
        timestamp_us: u64,
        codec: WsVideoCodec,
    ) -> Result<WsMediaSend> {
        match self
            .ws_media
            .try_encode(data, keyframe, timestamp_us, codec)
        {
            WsMediaSendOutcome::Queued(video) => {
                let frame_id = video.frame_id;
                let accounted = video.accounted_bytes;
                match self.control_out.send(video.into_frame()).await {
                    Ok(()) => Ok(WsMediaSend::Queued {
                        frame_id,
                        accounted_bytes: accounted,
                    }),
                    Err(_) => {
                        self.ws_media.release(accounted);
                        Err(EasyRemoteError::new(
                            ErrorCode::SessionExpired,
                            "session closed",
                        ))
                    }
                }
            }
            WsMediaSendOutcome::Backpressure => Ok(WsMediaSend::Backpressure),
            WsMediaSendOutcome::Disabled => Ok(WsMediaSend::Disabled),
        }
    }
}

/// Message the host receives from the server media bridge.
///
/// TODO(N5)：Message 变体较大（PeerMessage 约 300 字节）；改成 Box 需要同步改
/// er-hostd 与 duplex 的匹配点，留到 P12 随 WS 媒体桥一起收敛。
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum MediaBridgeEvent {
    /// The bridge accepted this socket.
    Joined { role: MediaRole, peer_present: bool },
    /// A control message from the browser (input, keyframe request, hello).
    Message(PeerMessage),
    /// The bridge or the peer closed the session.
    Closed(String),
}

enum BridgeCommand {
    Frame { payload: Vec<u8>, accounted: usize },
    Control(Vec<u8>),
    Close,
}

type WsSocket = WebSocketStream<MaybeTlsStream<TcpStream>>;
type WsSink = SplitSink<WsSocket, Message>;

/// Host-side client of the server media bridge.
///
/// Mirrors SignalClient: a background task owns the socket, events arrive on a
/// bounded channel, and video is queued through [WsMediaChannel] so the caller
/// gets backpressure instead of an unbounded queue.
pub struct MediaBridgeHost {
    pub events: mpsc::Receiver<MediaBridgeEvent>,
    out: mpsc::Sender<BridgeCommand>,
    channel: Arc<WsMediaChannel>,
    task: Option<JoinHandle<()>>,
}

impl Drop for MediaBridgeHost {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl MediaBridgeHost {
    /// Join the media bridge for one session.
    pub async fn connect(
        url: &str,
        session_id: SessionId,
        device_id: DeviceId,
        device_token: &str,
        config: WsMediaConfig,
    ) -> Result<Self> {
        let socket = dial_bridge(url, session_id, device_id, device_token).await?;
        let channel = Arc::new(WsMediaChannel::new(config));
        let (event_tx, events) = mpsc::channel(BRIDGE_CHANNEL_CAPACITY);
        let (out, out_rx) = mpsc::channel(BRIDGE_CHANNEL_CAPACITY);
        let pump_channel = Arc::clone(&channel);
        let task = tokio::spawn(run_bridge_pump(socket, event_tx, out_rx, pump_channel));
        Ok(Self {
            events,
            out,
            channel,
            task: None,
        }
        .with_task(task))
    }

    fn with_task(mut self, task: JoinHandle<()>) -> Self {
        self.task = Some(task);
        self
    }

    /// Queue one encoded access unit. Returns the send outcome so the caller can
    /// report real drop counters instead of pretending every frame left.
    pub async fn send_video(
        &self,
        data: &[u8],
        keyframe: bool,
        timestamp_us: u64,
        codec: WsVideoCodec,
    ) -> Result<WsMediaSend> {
        match self.channel.try_encode(data, keyframe, timestamp_us, codec) {
            WsMediaSendOutcome::Queued(video) => {
                let frame_id = video.frame_id;
                let accounted = video.accounted_bytes;
                let payload = video.payload;
                // The pump releases the budget once the frame is on the wire.
                match self
                    .out
                    .send(BridgeCommand::Frame { payload, accounted })
                    .await
                {
                    Ok(()) => Ok(WsMediaSend::Queued {
                        frame_id,
                        accounted_bytes: accounted,
                    }),
                    Err(_) => {
                        self.channel.release(accounted);
                        Err(EasyRemoteError::new(
                            ErrorCode::SessionExpired,
                            "bridge closed",
                        ))
                    }
                }
            }
            WsMediaSendOutcome::Backpressure => Ok(WsMediaSend::Backpressure),
            WsMediaSendOutcome::Disabled => Ok(WsMediaSend::Disabled),
        }
    }

    pub async fn send_control(&self, message: &PeerMessage) -> Result<()> {
        let payload = message.encode()?;
        self.out
            .send(BridgeCommand::Control(payload))
            .await
            .map_err(|_| EasyRemoteError::new(ErrorCode::SessionExpired, "bridge closed"))
    }

    pub fn stats(&self) -> WsMediaStats {
        self.channel.stats()
    }

    pub async fn close(&self) {
        let _ = self.out.send(BridgeCommand::Close).await;
    }
}

async fn dial_bridge(
    url: &str,
    session_id: SessionId,
    device_id: DeviceId,
    device_token: &str,
) -> Result<WsSocket> {
    let mut request = url.into_client_request().map_err(map_ws_error)?;
    // The bridge authenticates the upgrade for native clients (a browser is
    // recognised by its Origin header instead). Sending the token only inside
    // the Join message made the server reject the handshake with ER-1003, so the
    // host believed the bridge was unavailable and browser controllers never
    // saw a picture.
    let header = format!("Bearer {device_token}");
    request.headers_mut().insert(
        "authorization",
        header.parse().map_err(|_| {
            EasyRemoteError::new(
                ErrorCode::AuthTokenInvalid,
                "device token is not a valid header",
            )
        })?,
    );
    let (mut socket, _response) =
        tokio::time::timeout(BRIDGE_CONNECT_TIMEOUT, connect_async(request))
            .await
            .map_err(|_| {
                EasyRemoteError::new(
                    ErrorCode::NetNoCandidatePair,
                    "media bridge connect timed out",
                )
            })?
            .map_err(map_ws_error)?;
    let join = MediaBridgeMessage::Join {
        device_id,
        device_token: device_token.to_string(),
        session_id,
        role: MediaRole::Host,
        protocol_version: er_core::version::PROTOCOL_VERSION,
    };
    socket
        .send(Message::Binary(join.encode()?))
        .await
        .map_err(map_ws_error)?;
    Ok(socket)
}

async fn run_bridge_pump(
    socket: WsSocket,
    event_tx: mpsc::Sender<MediaBridgeEvent>,
    mut out_rx: mpsc::Receiver<BridgeCommand>,
    channel: Arc<WsMediaChannel>,
) {
    let (mut sink, mut stream) = socket.split();
    let mut last_activity = Instant::now();
    let mut heartbeat = tokio::time::interval(Duration::from_secs(10));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            command = out_rx.recv() => {
                match command {
                    Some(BridgeCommand::Frame { payload, accounted }) => {
                        // The bridge (and the browser) speak ER frame containers;
                        // the channel hands over the bare media payload. Sending
                        // it unwrapped made the server log "dropped a malformed
                        // frame" and the viewer saw nothing at all.
                        let framed = match Frame::new(FrameKind::Video, payload).encode() {
                            Ok(bytes) => bytes,
                            Err(err) => {
                                tracing::warn!(error = %err.message, "cannot frame a ws media access unit");
                                channel.release(accounted);
                                continue;
                            }
                        };
                        if send_binary(&mut sink, framed.to_vec()).await.is_err() {
                            channel.release(accounted);
                            let _ = event_tx.send(MediaBridgeEvent::Closed("bridge write failed".into())).await;
                            return;
                        }
                        channel.release(accounted);
                        last_activity = Instant::now();
                    }
                    Some(BridgeCommand::Control(payload)) => {
                        let frame = match Frame::new(FrameKind::Control, payload).encode() {
                            Ok(frame) => frame,
                            Err(err) => {
                                tracing::warn!(error = %err, "dropped a malformed control frame");
                                continue;
                            }
                        };
                        if send_binary(&mut sink, frame.to_vec()).await.is_err() {
                            let _ = event_tx.send(MediaBridgeEvent::Closed("bridge write failed".into())).await;
                            return;
                        }
                        last_activity = Instant::now();
                    }
                    Some(BridgeCommand::Close) => {
                        let _ = sink.close().await;
                        let _ = event_tx.send(MediaBridgeEvent::Closed("host closed".into())).await;
                        return;
                    }
                    None => {
                        let _ = sink.close().await;
                        let _ = event_tx.send(MediaBridgeEvent::Closed("host dropped the bridge".into())).await;
                        return;
                    }
                }
            }
            _ = heartbeat.tick() => {
                // The bridge socket is idle between frames when the capture is
                // paused; a Ping keeps NAT and proxy timeouts from closing it.
                if last_activity.elapsed() > Duration::from_secs(30)
                    && sink.send(Message::Ping(Vec::new())).await.is_err()
                {
                    let _ = event_tx
                        .send(MediaBridgeEvent::Closed("bridge ping failed".into()))
                        .await;
                    return;
                }
            }
            incoming = stream.next() => {
                match incoming {
                    Some(Ok(Message::Binary(bytes))) => {
                        last_activity = Instant::now();
                        handle_bridge_payload(&bytes, &event_tx).await;
                    }
                    Some(Ok(Message::Text(text))) => {
                        last_activity = Instant::now();
                        match serde_json::from_str::<PeerMessage>(&text) {
                            Ok(message) => { let _ = event_tx.send(MediaBridgeEvent::Message(message)).await; }
                            Err(err) => tracing::debug!(error = %err, "ignored a text bridge message"),
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => {
                        let _ = event_tx.send(MediaBridgeEvent::Closed("bridge socket closed".into())).await;
                        return;
                    }
                    Some(Ok(_)) => {}
                    Some(Err(err)) => {
                        let _ = event_tx.send(MediaBridgeEvent::Closed(format!("bridge transport error: {err}"))).await;
                        return;
                    }
                }
            }
        }
    }
}

async fn handle_bridge_payload(bytes: &[u8], event_tx: &mpsc::Sender<MediaBridgeEvent>) {
    let frame = match Frame::decode(Bytes::copy_from_slice(bytes)) {
        Ok(frame) => frame,
        Err(err) => {
            tracing::debug!(error = %err.message, "dropped a malformed bridge frame");
            return;
        }
    };
    match frame.kind {
        FrameKind::Control => match PeerMessage::decode(&frame.payload) {
            Ok(message) => {
                let _ = event_tx.send(MediaBridgeEvent::Message(message)).await;
            }
            Err(err) => tracing::debug!(error = %err.message, "dropped a malformed peer message"),
        },
        FrameKind::Signal => match MediaBridgeMessage::decode(bytes) {
            Ok(MediaBridgeMessage::Joined {
                role, peer_present, ..
            }) => {
                let _ = event_tx
                    .send(MediaBridgeEvent::Joined { role, peer_present })
                    .await;
            }
            Ok(MediaBridgeMessage::Error {
                code,
                message,
                fatal,
            }) => {
                if fatal {
                    let _ = event_tx
                        .send(MediaBridgeEvent::Closed(format!(
                            "bridge: {} {message}",
                            code.token()
                        )))
                        .await;
                } else {
                    tracing::warn!(code = %code.token(), message, "bridge reported a problem");
                }
            }
            Ok(MediaBridgeMessage::Bye { reason }) => {
                let _ = event_tx.send(MediaBridgeEvent::Closed(reason)).await;
            }
            Ok(MediaBridgeMessage::Join { .. }) => {
                tracing::debug!("ignored a nested bridge join");
            }
            Err(err) => tracing::debug!(error = %err.message, "dropped a malformed bridge message"),
        },
        FrameKind::Video => {
            // The host does not receive video; a controller-side socket would
            // decode the header here instead of silently dropping it.
            tracing::debug!("ignored inbound video on the host bridge socket");
        }
        _ => {}
    }
}

async fn send_binary(sink: &mut WsSink, payload: Vec<u8>) -> std::result::Result<(), ()> {
    sink.send(Message::Binary(payload)).await.map_err(|_| ())
}

fn map_ws_error(err: tokio_tungstenite::tungstenite::Error) -> EasyRemoteError {
    use tokio_tungstenite::tungstenite::Error as WsError;
    match err {
        WsError::Http(response) => {
            let status = response.status();
            let code = if status.as_u16() == 401 {
                ErrorCode::AuthTokenInvalid
            } else if status.as_u16() == 403 {
                ErrorCode::AuthForbidden
            } else {
                ErrorCode::NetNoCandidatePair
            };
            EasyRemoteError::new(
                code,
                format!("media bridge upgrade was rejected with HTTP {status}"),
            )
        }
        WsError::Url(error) => {
            EasyRemoteError::new(ErrorCode::ConfigInvalid, "media bridge URL is invalid")
                .with_detail(error.to_string())
        }
        other => EasyRemoteError::new(
            ErrorCode::NetNoCandidatePair,
            "media bridge transport failure",
        )
        .with_detail(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(limit: usize) -> WsMediaChannel {
        WsMediaChannel::new(WsMediaConfig::with_limit(limit))
    }

    #[test]
    fn disabled_channel_refuses_every_frame() {
        let channel = WsMediaChannel::new(WsMediaConfig::default());
        assert!(!channel.enabled());
        match channel.try_encode(b"payload", true, 0, WsVideoCodec::AvcAnnexB) {
            WsMediaSendOutcome::Disabled => {}
            other => panic!("expected disabled, got {other:?}"),
        }
        let stats = channel.stats();
        assert_eq!(stats.frames_dropped_disabled, 1);
        assert_eq!(stats.frames_queued, 0);
        assert_eq!(stats.inflight_bytes, 0);
    }

    #[test]
    fn encoded_frame_carries_the_media_ws_header() {
        let channel = channel(64 * 1024);
        let video = match channel.try_encode(b"annexb", true, 42, WsVideoCodec::AvcAnnexB) {
            WsMediaSendOutcome::Queued(video) => video,
            other => panic!("expected queued, got {other:?}"),
        };
        assert_eq!(video.accounted_bytes, HEADER_LEN + b"annexb".len());
        let frame = video.into_frame();
        assert_eq!(frame.kind, FrameKind::Video);
        let (header, data) = WsVideoHeader::decode(&frame.payload).expect("header");
        assert_eq!(header.frame_id, 0);
        assert!(header.keyframe);
        assert_eq!(header.timestamp_us, 42);
        assert_eq!(data, b"annexb");
    }

    #[test]
    fn frame_ids_are_monotonic_per_channel() {
        let channel = channel(1024 * 1024);
        let mut ids = Vec::new();
        for _ in 0..5 {
            if let WsMediaSendOutcome::Queued(video) =
                channel.try_encode(b"x", false, 0, WsVideoCodec::AvcAnnexB)
            {
                ids.push(video.frame_id);
            }
        }
        assert_eq!(ids, vec![0, 1, 2, 3, 4]);
    }

    /// The whole point of the budget: video must fail fast instead of queueing
    /// an unbounded backlog in front of the input channel.
    #[test]
    fn backpressure_drops_frames_instead_of_growing_the_queue() {
        let payload = vec![0u8; 1000];
        let channel = channel(2 * (HEADER_LEN + payload.len()));
        assert!(matches!(
            channel.try_encode(&payload, true, 0, WsVideoCodec::AvcAnnexB),
            WsMediaSendOutcome::Queued(_)
        ));
        assert!(matches!(
            channel.try_encode(&payload, false, 1, WsVideoCodec::AvcAnnexB),
            WsMediaSendOutcome::Queued(_)
        ));
        let stats = channel.stats();
        assert_eq!(
            stats.inflight_bytes as usize,
            2 * (HEADER_LEN + payload.len())
        );

        match channel.try_encode(&payload, false, 2, WsVideoCodec::AvcAnnexB) {
            WsMediaSendOutcome::Backpressure => {}
            other => panic!("expected back pressure, got {other:?}"),
        }
        let stats = channel.stats();
        assert_eq!(stats.frames_dropped_backpressure, 1);
        assert_eq!(stats.frames_queued, 2);

        // Releasing makes room again: the channel recovers, it does not wedge.
        channel.release(HEADER_LEN + payload.len());
        assert!(matches!(
            channel.try_encode(&payload, false, 3, WsVideoCodec::AvcAnnexB),
            WsMediaSendOutcome::Queued(_)
        ));
        assert_eq!(
            channel.stats().bytes_released as usize,
            HEADER_LEN + payload.len()
        );
    }

    #[test]
    fn a_frame_larger_than_the_ceiling_is_refused() {
        let channel = channel(HEADER_LEN + 10);
        let huge = vec![0u8; 64];
        assert!(matches!(
            channel.try_encode(&huge, true, 0, WsVideoCodec::AvcAnnexB),
            WsMediaSendOutcome::Backpressure
        ));
        assert_eq!(
            channel.stats().inflight_bytes,
            0,
            "a refused frame reserves nothing"
        );
    }

    #[test]
    fn config_is_off_by_default_with_a_finite_ceiling() {
        let config = WsMediaConfig::default();
        assert!(!config.enabled);
        assert_eq!(config.max_inflight_bytes, DEFAULT_MAX_INFLIGHT_BYTES);
        let turned_on = WsMediaConfig::enabled();
        assert!(turned_on.enabled);
    }
}
