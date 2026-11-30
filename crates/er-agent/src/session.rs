//! Peer session: handshake, reliable control stream, media channels.
//!
//! Topology: two peers open one UDP socket each. Signalling (candidates, tickets)
//! is exchanged through the control plane, but every byte that carries user
//! content travels peer to peer, or through the relay when no direct path exists.
//!
//! Datagram kinds on the session socket (see er_proto::media::MediaKind):
//! * Handshake - Noise XX messages, plaintext until the handshake completes,
//! * Control   - AEAD-sealed reliable-stream packets (input, clipboard, files, statistics),
//! * Video/Audio - AEAD-sealed media fragments, never retransmitted.
//!
//! The reliable stream exists because the control data must not be lost, while
//! the media must not wait for retransmissions. Both share one socket and one
//! key schedule, keeping the design compact and testable.

use crate::ws_media::{WsMediaChannel, WsMediaConfig};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::SessionId;
use er_crypto::handshake::{Established, PeerHandshake};
use er_crypto::identity::DeviceIdentity;
use er_crypto::record::{PacketReceiver, PacketSender, SessionKeys};
use er_crypto::ticket::ticket_digest;
use er_net::media_transport::{MediaEvent, MediaReceiver, MediaSender, ReceivedFrame};
use er_net::path::PathKind;
use er_net::reliable::{FrameReader, ReliableConfig, ReliableReceiver, ReliableSender};
use er_net::Dest;
use er_proto::framing::Frame;
use er_proto::media::{MediaHeader, MediaKind};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

/// How long the runner keeps the socket alive after the caller dropped the
/// handle, so the frames queued at that moment (a peer `End`) reach the wire and
/// their ACKs come back.
const CLOSE_FLUSH_TAIL: Duration = Duration::from_millis(250);
/// Hard upper bound for the closing flush: a vanished peer must not pin the task.
const CLOSE_FLUSH_MAX: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The device that requests control (initiator of the handshake).
    Controller,
    /// The device that shares its screen (responder).
    Host,
}

#[derive(Debug, Clone)]
pub struct SessionConfig {
    pub role: Role,
    pub session_id: SessionId,
    pub remote: SocketAddr,
    pub handshake_timeout: Duration,
    pub reliable: ReliableConfig,
    pub video_profile: er_proto::peer::VideoProfile,
    /// WebSocket media fallback switch (browser peers cannot use UDP).
    pub ws_media: WsMediaConfig,
}

impl SessionConfig {
    pub fn new(role: Role, session_id: SessionId, remote: SocketAddr) -> Self {
        Self {
            role,
            session_id,
            remote,
            handshake_timeout: Duration::from_secs(5),
            reliable: ReliableConfig::default(),
            video_profile: er_proto::peer::VideoProfile::default(),
            ws_media: WsMediaConfig::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum SessionEvent {
    Established {
        remote_static: [u8; 32],
        handshake_hash: [u8; 32],
    },
    ControlFrame(Frame),
    Video(ReceivedFrame),
    Feedback(er_proto::media::Feedback),
    PathError(String),
    Closed(String),
}

/// Channels a caller interacts with.
pub struct SessionHandle {
    pub events: mpsc::Receiver<SessionEvent>,
    pub control_out: mpsc::Sender<Frame>,
    pub video_out: mpsc::Sender<(Vec<u8>, bool)>,
    pub feedback_out: mpsc::Sender<er_proto::media::Feedback>,
    pub session_tag: u32,
    pub remote: SocketAddr,
    /// In-flight budget for the WebSocket media fallback (see crate::ws_media).
    pub ws_media: Arc<WsMediaChannel>,
    local: SocketAddr,
}

impl std::fmt::Debug for SessionHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionHandle")
            .field("session_tag", &self.session_tag)
            .field("remote", &self.remote)
            .field("local", &self.local)
            .finish_non_exhaustive()
    }
}

impl SessionHandle {
    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }

    pub async fn send_control(&self, frame: Frame) -> Result<()> {
        self.control_out
            .send(frame)
            .await
            .map_err(|_| EasyRemoteError::new(ErrorCode::SessionExpired, "session closed"))
    }

    pub async fn send_video(&self, data: Vec<u8>, keyframe: bool) -> Result<()> {
        self.video_out
            .send((data, keyframe))
            .await
            .map_err(|_| EasyRemoteError::new(ErrorCode::SessionExpired, "session closed"))
    }

    pub async fn send_json<T: serde::Serialize>(&self, value: &T) -> Result<()> {
        let payload = serde_json::to_vec(value)?;
        self.send_control(Frame::new(er_proto::framing::FrameKind::Control, payload))
            .await
    }
}

/// Perform the handshake and return an established session handle.
pub async fn establish(
    socket: Arc<UdpSocket>,
    local: SocketAddr,
    remote: SocketAddr,
    identity: &DeviceIdentity,
    peer_static: Option<[u8; 32]>,
    ticket: &str,
    config: SessionConfig,
) -> Result<SessionHandle> {
    let prologue = ticket_digest(ticket);
    let local_static = identity.noise_static_secret();
    let _handshake = match config.role {
        Role::Controller => PeerHandshake::initiator(&local_static, peer_static, &prologue)?,
        Role::Host => PeerHandshake::responder(&local_static, peer_static, &prologue)?,
    };
    establish_via(
        socket,
        local,
        remote,
        Dest::Direct(remote),
        identity,
        peer_static,
        ticket,
        config,
    )
    .await
}

/// Establish a session over an explicit path (direct peer address or relay).
// TODO(N5)：参数 8 个，超过 R3 的 5 个上限；随 legacy 会话在 P12 退役时改为配置结构体。
#[allow(clippy::too_many_arguments)]
pub async fn establish_via(
    socket: Arc<UdpSocket>,
    local: SocketAddr,
    remote: SocketAddr,
    dest: Dest,
    identity: &DeviceIdentity,
    peer_static: Option<[u8; 32]>,
    ticket: &str,
    config: SessionConfig,
) -> Result<SessionHandle> {
    let prologue = ticket_digest(ticket);
    let local_static = identity.noise_static_secret();
    let handshake = match config.role {
        Role::Controller => PeerHandshake::initiator(&local_static, peer_static, &prologue)?,
        Role::Host => PeerHandshake::responder(&local_static, peer_static, &prologue)?,
    };
    let established =
        drive_handshake(&socket, remote, &dest, handshake, config.handshake_timeout).await?;
    let keys = SessionKeys::derive(&established.handshake_hash, ticket.as_bytes())
        .map_err(|e| EasyRemoteError::new(ErrorCode::SessionHandshakeFailed, e.to_string()))?;
    build_session(socket, local, remote, dest, config, established, keys).await
}

/// Host side: wait for the first handshake datagram from any source, learn the
/// peer address (this is what makes hole punching and relay paths equivalent),
/// then complete the handshake towards that address.
// TODO(N5)：参数 8 个，超过 R3 的 5 个上限；随 legacy 会话在 P12 退役时改为配置结构体。
#[allow(clippy::too_many_arguments)]
pub async fn establish_host(
    socket: Arc<UdpSocket>,
    local: SocketAddr,
    identity: &DeviceIdentity,
    peer_static: Option<[u8; 32]>,
    ticket: &str,
    config: SessionConfig,
    relay_endpoint: Option<SocketAddr>,
    relay_tag: u32,
) -> Result<SessionHandle> {
    if let Some(endpoint) = relay_endpoint {
        // The relay only forwards once both slots have spoken, so the host has to
        // announce itself before it can receive the controller's message 1.
        let client = er_net::relay::RelayClient::new(
            socket.clone(),
            endpoint,
            relay_tag,
            er_net::relay::slot::HOST,
        );
        let header = MediaHeader {
            kind: MediaKind::Probe,
            session_tag: 0,
            seq: 0,
            frame_id: 0,
            fragment_index: 0,
            fragment_count: 1,
        };
        let probe = header.encode_vec().to_vec();
        for _ in 0..3 {
            let _ = client.send(&probe).await;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    let deadline = Instant::now() + config.handshake_timeout;
    let mut buf = vec![0u8; 4096];
    let peer = loop {
        let wait =
            Duration::from_millis(400).min(deadline.saturating_duration_since(Instant::now()));
        if wait.is_zero() {
            return Err(EasyRemoteError::new(
                ErrorCode::SessionHandshakeFailed,
                "no peer handshake arrived",
            ));
        }
        match tokio::time::timeout(wait, socket.recv_from(&mut buf)).await {
            Ok(Ok((n, from))) => {
                // Relay traffic arrives wrapped; unwrap before inspecting it.
                let payload = match relay_endpoint {
                    Some(endpoint) if endpoint == from => {
                        match er_net::relay::decode_datagram(&buf[..n]) {
                            Ok((_, payload)) => payload,
                            Err(_) => continue,
                        }
                    }
                    _ => &buf[..n],
                };
                if let Ok((header, _)) = MediaHeader::decode(bytes::Bytes::copy_from_slice(payload))
                {
                    if header.kind == MediaKind::Handshake {
                        break from;
                    }
                }
            }
            Ok(Err(e)) => {
                return Err(EasyRemoteError::new(
                    ErrorCode::SessionHandshakeFailed,
                    format!("recv handshake: {e}"),
                ))
            }
            Err(_) => continue,
        }
    };
    let dest = match relay_endpoint {
        Some(endpoint) if endpoint == peer => Dest::Relay(er_net::relay::RelayClient::new(
            socket.clone(),
            endpoint,
            relay_tag,
            er_net::relay::slot::HOST,
        )),
        _ => Dest::Direct(peer),
    };
    // The controller keeps retransmitting message 1 until it sees message 2, so a
    // fresh responder handshake towards the learned address is safe.
    let mut config = config;
    config.handshake_timeout = Duration::from_secs(5);
    establish_via(
        socket,
        local,
        peer,
        dest,
        identity,
        peer_static,
        ticket,
        config,
    )
    .await
}

/// Controller side: try candidates in priority order, then fall back to the
/// relay allocation. Returns the session and the path that actually worked.
// TODO(N5)：参数 8 个，超过 R3 的 5 个上限；随 legacy 会话在 P12 退役时改为配置结构体。
#[allow(clippy::too_many_arguments)]
pub async fn establish_controller(
    socket: Arc<UdpSocket>,
    local: SocketAddr,
    candidates: &[SocketAddr],
    relay: Option<(SocketAddr, u32)>,
    identity: &DeviceIdentity,
    peer_static: Option<[u8; 32]>,
    ticket: &str,
    config: SessionConfig,
) -> Result<(SessionHandle, PathKind)> {
    let mut last_error = None;
    for candidate in candidates {
        let mut attempt = config.clone();
        attempt.handshake_timeout = config.handshake_timeout.min(Duration::from_millis(1200));
        match establish_via(
            socket.clone(),
            local,
            *candidate,
            Dest::Direct(*candidate),
            identity,
            peer_static,
            ticket,
            attempt,
        )
        .await
        {
            Ok(handle) => return Ok((handle, PathKind::Direct)),
            Err(err) => {
                tracing::debug!(candidate = %candidate, error = %err, "direct path failed");
                last_error = Some(err);
            }
        }
    }
    if let Some((endpoint, tag)) = relay {
        let relay_client = er_net::relay::RelayClient::new(
            socket.clone(),
            endpoint,
            tag,
            er_net::relay::slot::CONTROLLER,
        );
        let mut attempt = config;
        attempt.handshake_timeout = Duration::from_secs(5);
        match establish_via(
            socket.clone(),
            local,
            endpoint,
            Dest::Relay(relay_client),
            identity,
            peer_static,
            ticket,
            attempt,
        )
        .await
        {
            Ok(handle) => return Ok((handle, PathKind::Relay)),
            Err(err) => last_error = Some(err),
        }
    }
    Err(
        EasyRemoteError::new(ErrorCode::NetNoCandidatePair, "no usable path to the peer")
            .with_detail(
                last_error
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "no candidate and no relay".to_string()),
            ),
    )
}

/// Strip the relay header from an inbound datagram. The relay is a dumb
/// forwarder: it prepends [tag u32][slot u8] that the peers must validate.
fn strip_relay<'a>(dest: &Dest, datagram: &'a [u8]) -> Result<&'a [u8]> {
    match dest {
        Dest::Direct(_) => Ok(datagram),
        Dest::Relay(client) => {
            let (header, payload) = er_net::relay::decode_datagram(datagram)?;
            if header.tag != client.tag() {
                return Err(EasyRemoteError::new(
                    ErrorCode::NetRelayRejected,
                    "relay tag mismatch",
                ));
            }
            Ok(payload)
        }
    }
}

async fn send_via(dest: &Dest, socket: &UdpSocket, remote: SocketAddr, bytes: &[u8]) -> Result<()> {
    match dest {
        Dest::Direct(_) => {
            socket.send_to(bytes, remote).await.map_err(|e| {
                EasyRemoteError::new(ErrorCode::SessionHandshakeFailed, format!("send: {e}"))
            })?;
        }
        Dest::Relay(client) => {
            client.send(bytes).await?;
        }
    }
    Ok(())
}

async fn drive_handshake(
    socket: &UdpSocket,
    remote: SocketAddr,
    dest: &Dest,
    mut handshake: PeerHandshake,
    timeout: Duration,
) -> Result<Established> {
    let deadline = Instant::now() + timeout;
    let _buf = vec![0u8; 2048];
    let tag = 0u32; // handshake packets are tagged 0; the ticket protects them.
    let mk = |body: &[u8]| -> Vec<u8> {
        let header = MediaHeader {
            kind: MediaKind::Handshake,
            session_tag: tag,
            seq: 0,
            frame_id: 0,
            fragment_index: 0,
            fragment_count: 1,
        };
        let mut out = header.encode_vec().to_vec();
        out.extend_from_slice(body);
        out
    };

    if !handshake.is_initiator() {
        // Responder: wait for message 1 first.
        let mut attempts = 0u32;
        let msg1 = loop {
            match recv_handshake_body(socket, remote, dest, deadline).await {
                Ok(body) => break body,
                Err(e) => {
                    attempts += 1;
                    if attempts >= 12 {
                        return Err(e);
                    }
                }
            }
        };
        handshake.read_message(&msg1)?;
        let msg2 = handshake.write_message(&[])?;
        let mut attempts = 0u32;
        loop {
            send_via(dest, socket, remote, &mk(&msg2)).await?;
            match recv_handshake_body(socket, remote, dest, deadline).await {
                Ok(body) if body.len() > 1 => {
                    handshake.read_message(&body)?;
                    break;
                }
                _ => {
                    attempts += 1;
                    if attempts >= 12 || Instant::now() >= deadline {
                        return Err(EasyRemoteError::new(
                            ErrorCode::SessionHandshakeFailed,
                            "responder did not receive message 3",
                        ));
                    }
                }
            }
        }
        return handshake
            .finish()
            .map_err(|e| EasyRemoteError::new(ErrorCode::SessionHandshakeFailed, e.to_string()));
    }

    // Initiator: send message 1 until message 2 arrives.
    let msg1 = handshake.write_message(&[])?;
    let mut attempts = 0u32;
    let msg2 = loop {
        send_via(dest, socket, remote, &mk(&msg1)).await?;
        match recv_handshake_body(socket, remote, dest, deadline).await {
            Ok(body) => break body,
            Err(_) => {
                attempts += 1;
                if attempts >= 12 || Instant::now() >= deadline {
                    return Err(EasyRemoteError::new(
                        ErrorCode::SessionHandshakeFailed,
                        "no handshake response from peer",
                    ));
                }
            }
        }
    };
    handshake.read_message(&msg2)?;
    let msg3 = handshake.write_message(&[])?;
    // Message 3 is the last one; send it a few times because the peer may have
    // lost the first copy while retransmitting message 2.
    for _ in 0..3 {
        send_via(dest, socket, remote, &mk(&msg3)).await.ok();
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    handshake
        .finish()
        .map_err(|e| EasyRemoteError::new(ErrorCode::SessionHandshakeFailed, e.to_string()))
}

/// Receive the next Noise handshake datagram from the peer.
async fn recv_handshake_body(
    socket: &UdpSocket,
    remote: SocketAddr,
    dest: &Dest,
    deadline: Instant,
) -> Result<Vec<u8>> {
    let mut buf = vec![0u8; 4096];
    loop {
        let wait =
            Duration::from_millis(400).min(deadline.saturating_duration_since(Instant::now()));
        if wait.is_zero() {
            return Err(EasyRemoteError::new(
                ErrorCode::SessionHandshakeFailed,
                "peer handshake timed out",
            ));
        }
        match tokio::time::timeout(wait, socket.recv_from(&mut buf)).await {
            Ok(Ok((n, from))) if from == remote => {
                let payload = strip_relay(dest, &buf[..n])?;
                let (header, body) = MediaHeader::decode(bytes::Bytes::copy_from_slice(payload))?;
                if header.kind != MediaKind::Handshake {
                    continue;
                }
                return Ok(body.to_vec());
            }
            Ok(Ok(_)) => continue,
            Ok(Err(e)) => {
                return Err(EasyRemoteError::new(
                    ErrorCode::SessionHandshakeFailed,
                    format!("recv handshake: {e}"),
                ))
            }
            Err(_) => {
                return Err(EasyRemoteError::new(
                    ErrorCode::SessionHandshakeFailed,
                    "handshake datagram timeout",
                ))
            }
        }
    }
}

async fn build_session(
    socket: Arc<UdpSocket>,
    local: SocketAddr,
    remote: SocketAddr,
    dest: Dest,
    config: SessionConfig,
    established: Established,
    keys: SessionKeys,
) -> Result<SessionHandle> {
    let session_tag = u32::from_be_bytes([
        config.session_id.as_bytes()[0],
        config.session_id.as_bytes()[1],
        config.session_id.as_bytes()[2],
        config.session_id.as_bytes()[3],
    ]);
    let (control_key, media_key, media_prefix) = match config.role {
        Role::Controller => (&keys.control_c2s, &keys.media_c2s, keys.media_prefix_c2s),
        Role::Host => (&keys.control_s2c, &keys.media_s2c, keys.media_prefix_s2c),
    };
    let control_out = PacketSender::new(control_key, [0xC0, 0x01, 0x00, 0x00]);
    // The nonce prefix is per direction but must match the sender's prefix for
    // that direction; the keys already differ, so one constant prefix is safe.
    let control_in = PacketReceiver::new(
        match config.role {
            Role::Controller => &keys.control_s2c,
            Role::Host => &keys.control_c2s,
        },
        [0xC0, 0x01, 0x00, 0x00],
    );
    // Audio shares the key with video but must never share the nonce prefix.
    let audio_prefix = {
        let mut p = media_prefix;
        p[3] ^= 0x01;
        p
    };
    let incoming_key = match config.role {
        Role::Controller => &keys.media_s2c,
        Role::Host => &keys.media_c2s,
    };
    let incoming_prefix = match config.role {
        Role::Controller => keys.media_prefix_s2c,
        Role::Host => keys.media_prefix_c2s,
    };
    let mut incoming_audio_prefix = incoming_prefix;
    incoming_audio_prefix[3] ^= 0x01;

    let video_out = PacketSender::new(media_key, media_prefix);
    let audio_out = PacketSender::new(media_key, audio_prefix);
    let video_in = PacketReceiver::new(incoming_key, incoming_prefix);
    let audio_in = PacketReceiver::new(incoming_key, incoming_audio_prefix);

    let (event_tx, event_rx) = mpsc::channel(256);
    let (control_tx, control_rx) = mpsc::channel(256);
    let (video_tx, video_rx) = mpsc::channel(64);
    let (feedback_tx, feedback_rx) = mpsc::channel(16);
    // One budget shared by the handle and the runner: the handle reserves bytes
    // when it queues a fallback frame, the runner gives them back once the frame
    // is handed to the reliable sender.
    let ws_media = Arc::new(WsMediaChannel::new(config.ws_media));

    let handle = SessionHandle {
        events: event_rx,
        control_out: control_tx,
        video_out: video_tx,
        feedback_out: feedback_tx,
        session_tag,
        remote,
        ws_media: Arc::clone(&ws_media),
        local,
    };

    // Media shares the session socket so the NAT mapping and the path stay
    // identical for control and video.
    let media_sender = MediaSender::new(
        socket.clone(),
        dest.clone(),
        video_out,
        audio_out,
        session_tag,
    );
    let runner = SessionRunner {
        socket,
        remote,
        dest,
        session_tag,
        control_out,
        control_in,
        reliable_out: ReliableSender::new(config.reliable.clone()),
        reliable_in: ReliableReceiver::new(config.reliable.clone()),
        reader: FrameReader::default(),
        media_out: media_sender,
        media_in: MediaReceiver::new(session_tag, video_in, audio_in),
        event_tx,
        control_rx,
        video_rx,
        feedback_rx,
        ws_media,
        control_seq: 0,
        last_ack: Instant::now(),
        established_remote: established.remote_static,
        handshake_hash: established.handshake_hash,
    };
    tokio::spawn(async move { runner.run().await });
    Ok(handle)
}

struct SessionRunner {
    socket: Arc<UdpSocket>,
    remote: SocketAddr,
    dest: Dest,
    session_tag: u32,
    control_out: PacketSender,
    control_in: PacketReceiver,
    reliable_out: ReliableSender,
    reliable_in: ReliableReceiver,
    reader: FrameReader,
    media_out: MediaSender,
    media_in: MediaReceiver,
    event_tx: mpsc::Sender<SessionEvent>,
    control_rx: mpsc::Receiver<Frame>,
    video_rx: mpsc::Receiver<(Vec<u8>, bool)>,
    feedback_rx: mpsc::Receiver<er_proto::media::Feedback>,
    /// Fallback video budget: released as queued frames reach the sender.
    ws_media: Arc<WsMediaChannel>,
    control_seq: u32,
    last_ack: Instant,
    established_remote: [u8; 32],
    handshake_hash: [u8; 32],
}

impl SessionRunner {
    async fn run(mut self) {
        let _ = self
            .event_tx
            .send(SessionEvent::Established {
                remote_static: self.established_remote,
                handshake_hash: self.handshake_hash,
            })
            .await;
        let mut tick = tokio::time::interval(Duration::from_millis(10));
        let started = Instant::now();
        let mut buf = vec![0u8; 4096];
        // Dropping the handle closes every outbound channel at once. The frames
        // still queued at that moment (a peer `End`, the last clipboard update)
        // are only *enqueued* into the reliable sender by `control_rx`; the tick
        // arm is what actually transmits them. Returning as soon as a channel
        // reports `None` therefore drops them silently and the peer never learns
        // the session ended. Closing is a flush phase instead: keep polling the
        // sender (and answering ACKs) until the stream drained, bounded by a
        // grace period so a dead peer cannot pin the task.
        let mut closing: Option<Instant> = None;
        loop {
            tokio::select! {
                incoming = self.socket.recv_from(&mut buf) => {
                    match incoming {
                        Ok((n, from)) if from == self.remote => {
                            if let Err(e) = self.on_datagram(&buf[..n]).await {
                                let _ = self.event_tx.send(SessionEvent::PathError(e.to_string())).await;
                            }
                        }
                        Ok(_) => continue,
                        Err(e) => {
                            let _ = self.event_tx.send(SessionEvent::Closed(e.to_string())).await;
                            return;
                        }
                    }
                }
                frame = self.control_rx.recv(), if closing.is_none() => {
                    match frame {
                        Some(frame) => {
                            let ws_accounted = if frame.kind == er_proto::framing::FrameKind::Video {
                                // Only the sender knows when a fallback frame
                                // actually left; paying the budget back here
                                // turns a slow socket into backpressure
                                // instead of a growing queue.
                                Some(frame.payload.len())
                            } else {
                                None
                            };
                            match frame.encode() {
                                Ok(bytes) => {
                                    self.reliable_out.enqueue(&bytes);
                                    if let Some(bytes) = ws_accounted {
                                        self.ws_media.release(bytes);
                                    }
                                }
                                Err(e) => {
                                    if let Some(bytes) = ws_accounted {
                                        self.ws_media.release(bytes);
                                    }
                                    let _ = self.event_tx.send(SessionEvent::PathError(e.to_string())).await;
                                }
                            }
                        }
                        None => {
                            tracing::debug!("session caller closed the control channel; flushing");
                            closing = Some(Instant::now());
                        }
                    }
                }
                video = self.video_rx.recv(), if closing.is_none() => {
                    match video {
                        Some((data, keyframe)) => {
                            if let Err(e) = self.media_out.send_frame(MediaKind::Video, &data, keyframe).await {
                                let _ = self.event_tx.send(SessionEvent::PathError(e.to_string())).await;
                            }
                        }
                        None => closing = Some(Instant::now()),
                    }
                }
                fb = self.feedback_rx.recv(), if closing.is_none() => {
                    if let Some(fb) = fb {
                        let _ = self.media_out.send_feedback(&fb).await;
                    } else {
                        closing = Some(Instant::now());
                    }
                }
                _ = tick.tick() => {
                    let now = Instant::now();
                    let packets = self.reliable_out.poll(now);
                    for packet in packets {
                        if let Err(e) = self.send_control_body(packet).await {
                            let _ = self.event_tx.send(SessionEvent::PathError(e.to_string())).await;
                        }
                    }
                    if self.last_ack.elapsed() >= Duration::from_millis(20) {
                        self.send_ack().await;
                    }
                    self.media_in.tick(started.elapsed().as_millis() as u64);
                    if let Some(since) = closing {
                        let drained = self.reliable_out.buffered() == 0;
                        if (drained && since.elapsed() >= CLOSE_FLUSH_TAIL) || since.elapsed() >= CLOSE_FLUSH_MAX {
                            tracing::debug!(
                                pending_bytes = self.reliable_out.buffered(),
                                ms = since.elapsed().as_millis() as u64,
                                "session closed after the final flush"
                            );
                            return;
                        }
                    }
                }
            }
        }
    }

    async fn send_control_body(&mut self, body: Vec<u8>) -> Result<()> {
        let header = MediaHeader {
            kind: MediaKind::Control,
            session_tag: self.session_tag,
            seq: self.control_seq,
            frame_id: 0,
            fragment_index: 0,
            fragment_count: 1,
        };
        self.control_seq = self.control_seq.wrapping_add(1);
        let ad = header.encode_vec();
        let ciphertext = self
            .control_out
            .seal(header.seq as u64, &body, &ad)
            .map_err(|e| EasyRemoteError::new(ErrorCode::InternalError, e.to_string()))?;
        let mut datagram = Vec::with_capacity(ad.len() + ciphertext.len());
        datagram.extend_from_slice(&ad);
        datagram.extend_from_slice(&ciphertext);
        send_via(&self.dest, &self.socket, self.remote, &datagram)
            .await
            .map_err(|e| {
                EasyRemoteError::new(ErrorCode::NetNoCandidatePair, format!("send control: {e}"))
            })?;
        Ok(())
    }

    async fn send_ack(&mut self) {
        let ack = self.reliable_in.current_ack();
        self.last_ack = Instant::now();
        let _ = self.send_control_body(ack.encode()).await;
    }

    async fn on_datagram(&mut self, datagram: &[u8]) -> Result<()> {
        let datagram = strip_relay(&self.dest, datagram)?;
        let (header, ciphertext) = MediaHeader::decode(bytes::Bytes::copy_from_slice(datagram))?;
        match header.kind {
            MediaKind::Control => {
                let ad = header.encode_vec();
                let body = match self.control_in.open(header.seq as u64, &ciphertext, &ad) {
                    Ok(body) => body,
                    Err(er_crypto::CryptoError::ReplayDetected) => return Ok(()),
                    Err(e) => {
                        return Err(EasyRemoteError::new(
                            ErrorCode::NetPacketAuthFailed,
                            e.to_string(),
                        ))
                    }
                };
                if let Some(ack) = er_net::reliable::Ack::decode(&body) {
                    self.reliable_out.on_ack(&ack);
                    return Ok(());
                }
                if let Some(ack) = self.reliable_in.on_data(&body) {
                    let _ = self.send_control_body(ack.encode()).await;
                }
                let delivered = self.reliable_in.read();
                if !delivered.is_empty() {
                    self.reader.push(&delivered);
                    while let Some(frame) = self.reader.next_frame() {
                        if self
                            .event_tx
                            .send(SessionEvent::ControlFrame(frame))
                            .await
                            .is_err()
                        {
                            return Ok(());
                        }
                    }
                }
                Ok(())
            }
            MediaKind::Video | MediaKind::Audio => {
                match self.media_in.push(datagram, 0)? {
                    Some(MediaEvent::Frame(frame)) => {
                        let _ = self.event_tx.send(SessionEvent::Video(frame)).await;
                    }
                    Some(MediaEvent::Feedback(fb)) => {
                        let _ = self.event_tx.send(SessionEvent::Feedback(fb)).await;
                    }
                    _ => {}
                }
                Ok(())
            }
            MediaKind::Handshake => Ok(()),
            MediaKind::Probe | MediaKind::Feedback => Ok(()),
        }
    }
}
