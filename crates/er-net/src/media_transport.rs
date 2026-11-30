//! Media datagram pipeline: fragmentation, AEAD, loss detection, feedback.
//!
//! Responsibilities:
//! * split an access unit into MTU-safe fragments and encrypt each fragment;
//! * decrypt, reject replays and reassemble on the receiving side;
//! * detect frame loss and produce NACK lists;
//! * drive a simple, loss-based bitrate controller from receiver reports.
//!
//! The channel is transport agnostic: the caller decides whether datagrams go
//! directly to the peer or through the relay.

use crate::relay::RelayClient;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_crypto::record::{PacketReceiver, PacketSender};
use er_proto::media::{
    fragment_frame, Feedback, FrameAssembler, MediaHeader, MediaKind, MAX_DATAGRAM,
};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;

/// Where datagrams are sent.
#[derive(Clone)]
pub enum Dest {
    Direct(SocketAddr),
    Relay(RelayClient),
}

impl std::fmt::Debug for Dest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Dest::Direct(addr) => f.debug_tuple("Direct").field(addr).finish(),
            Dest::Relay(client) => f.debug_tuple("Relay").field(&client.endpoint()).finish(),
        }
    }
}

impl Dest {
    pub async fn send(&self, socket: &UdpSocket, datagram: &[u8]) -> Result<()> {
        match self {
            Dest::Direct(addr) => {
                socket.send_to(datagram, *addr).await.map_err(|e| {
                    EasyRemoteError::new(ErrorCode::NetPacketAuthFailed, format!("udp send: {e}"))
                })?;
            }
            Dest::Relay(client) => {
                client.send(datagram).await?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SendReport {
    pub frame_id: u32,
    pub packets: u32,
    pub bytes: u64,
}

/// Sending half of the media channel.
pub struct MediaSender {
    socket: Arc<UdpSocket>,
    dest: Dest,
    /// Separate ciphers per kind: video and audio have independent sequence
    /// spaces, so sharing one key/prefix would repeat a nonce.
    video_cipher: PacketSender,
    audio_cipher: PacketSender,
    session_tag: u32,
    next_video_seq: u32,
    next_audio_seq: u32,
    next_frame_id: u32,
    max_payload: usize,
}

impl MediaSender {
    pub fn new(
        socket: Arc<UdpSocket>,
        dest: Dest,
        video_cipher: PacketSender,
        audio_cipher: PacketSender,
        session_tag: u32,
    ) -> Self {
        Self {
            socket,
            dest,
            video_cipher,
            audio_cipher,
            session_tag,
            next_video_seq: 0,
            next_audio_seq: 0,
            next_frame_id: 0,
            max_payload: MAX_DATAGRAM - 20 - 16,
        }
    }

    pub fn set_dest(&mut self, dest: Dest) {
        self.dest = dest;
    }

    pub fn dest(&self) -> &Dest {
        &self.dest
    }

    /// Fragment, encrypt and send one access unit.
    pub async fn send_frame(
        &mut self,
        kind: MediaKind,
        data: &[u8],
        keyframe: bool,
    ) -> Result<SendReport> {
        let max_fragments = er_proto::media::MAX_FRAGMENTS as usize;
        if data.len() > self.max_payload.saturating_mul(max_fragments) {
            return Err(EasyRemoteError::new(
                ErrorCode::NetMtuExceeded,
                format!(
                    "access unit of {} bytes exceeds the fragment budget",
                    data.len()
                ),
            ));
        }
        let frame_id = self.next_frame_id;
        self.next_frame_id = self.next_frame_id.wrapping_add(1);
        let start_seq = match kind {
            MediaKind::Audio => self.next_audio_seq,
            _ => self.next_video_seq,
        };
        let fragments = fragment_frame(
            frame_id,
            data,
            self.max_payload,
            start_seq,
            self.session_tag,
            kind,
        );
        let mut bytes = 0u64;
        let cipher = if kind == MediaKind::Audio {
            &self.audio_cipher
        } else {
            &self.video_cipher
        };
        for (header, payload) in &fragments {
            let ad = header.encode_vec();
            let ciphertext = cipher
                .seal(header.seq as u64, payload, &ad)
                .map_err(|e| EasyRemoteError::new(ErrorCode::MediaEncoderFailed, e.to_string()))?;
            let mut datagram = Vec::with_capacity(ad.len() + ciphertext.len());
            datagram.extend_from_slice(&ad);
            datagram.extend_from_slice(&ciphertext);
            bytes += datagram.len() as u64;
            self.dest.send(&self.socket, &datagram).await?;
        }
        let count = fragments.len() as u32;
        match kind {
            MediaKind::Audio => self.next_audio_seq += count,
            _ => self.next_video_seq += count,
        }
        let _ = keyframe; // keyframe flags travel in the codec bitstream
        Ok(SendReport {
            frame_id,
            packets: count,
            bytes,
        })
    }

    /// Send an encrypted feedback report.
    pub async fn send_feedback(&mut self, feedback: &Feedback) -> Result<()> {
        let payload = serde_json::to_vec(feedback)?;
        let header = MediaHeader {
            kind: MediaKind::Feedback,
            session_tag: self.session_tag,
            seq: self.next_video_seq,
            frame_id: 0,
            fragment_index: 0,
            fragment_count: 1,
        };
        let ad = header.encode_vec();
        let ciphertext = self
            .video_cipher
            .seal(header.seq as u64, &payload, &ad)
            .map_err(|e| EasyRemoteError::new(ErrorCode::InternalError, e.to_string()))?;
        let mut datagram = Vec::with_capacity(ad.len() + ciphertext.len());
        datagram.extend_from_slice(&ad);
        datagram.extend_from_slice(&ciphertext);
        self.dest.send(&self.socket, &datagram).await
    }

    pub fn next_frame_id(&self) -> u32 {
        self.next_frame_id
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedFrame {
    pub frame_id: u32,
    pub data: Vec<u8>,
    pub keyframe: bool,
    pub kind: MediaKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaEvent {
    Frame(ReceivedFrame),
    Feedback(Feedback),
    /// Connectivity probe; the receiver must echo it back through the same path.
    Probe {
        nonce: u32,
        rtt_echo: bool,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReceiverStats {
    pub packets: u64,
    pub bytes: u64,
    pub frames: u64,
    pub frames_lost: u64,
    pub frames_late: u64,
    pub replay_rejected: u64,
    pub keyframes: u64,
}

/// Receiving half of the media channel.
pub struct MediaReceiver {
    session_tag: u32,
    video_cipher: PacketReceiver,
    audio_cipher: PacketReceiver,
    video_assembler: FrameAssembler,
    audio_assembler: FrameAssembler,
    stats: ReceiverStats,
    expected_frame: u32,
    nack: VecDeque<u32>,
    last_feedback: Instant,
    jitter_us: f64,
    last_arrival: Option<Instant>,
    rtt_us: f64,
    queue_delay_ms: u32,
    target_kbps: u32,
    need_keyframe: bool,
}

impl MediaReceiver {
    pub fn new(
        session_tag: u32,
        video_cipher: PacketReceiver,
        audio_cipher: PacketReceiver,
    ) -> Self {
        Self {
            session_tag,
            video_cipher,
            audio_cipher,
            video_assembler: FrameAssembler::new(),
            audio_assembler: FrameAssembler::new(),
            stats: ReceiverStats::default(),
            expected_frame: 0,
            nack: VecDeque::new(),
            last_feedback: Instant::now(),
            jitter_us: 0.0,
            last_arrival: None,
            rtt_us: 0.0,
            queue_delay_ms: 0,
            target_kbps: 0,
            need_keyframe: false,
        }
    }

    pub fn stats(&self) -> &ReceiverStats {
        &self.stats
    }

    /// Feed one datagram received from the peer (or forwarded by the relay).
    pub fn push(&mut self, datagram: &[u8], now_ms: u64) -> Result<Option<MediaEvent>> {
        let bytes = bytes::Bytes::copy_from_slice(datagram);
        let (header, ciphertext) = MediaHeader::decode(bytes)?;
        if header.session_tag != self.session_tag {
            return Err(EasyRemoteError::new(
                ErrorCode::NetSessionMismatch,
                "media datagram belongs to another session",
            ));
        }
        let ad = header.encode_vec();
        if matches!(header.kind, MediaKind::Handshake | MediaKind::Control) {
            // Owned by the session layer, not by the media receiver.
            return Ok(None);
        }
        let plaintext = match header.kind {
            MediaKind::Audio => self.audio_cipher.open(header.seq as u64, &ciphertext, &ad),
            _ => self.video_cipher.open(header.seq as u64, &ciphertext, &ad),
        };
        let plaintext = match plaintext {
            Ok(value) => value,
            Err(er_crypto::CryptoError::ReplayDetected) => {
                self.stats.replay_rejected += 1;
                return Ok(None);
            }
            Err(e) => {
                return Err(EasyRemoteError::new(
                    ErrorCode::NetPacketAuthFailed,
                    e.to_string(),
                ))
            }
        };
        self.stats.packets += 1;
        self.stats.bytes += datagram.len() as u64;

        // Inter-arrival jitter (RFC 3550 style).
        let now = Instant::now();
        if let Some(last) = self.last_arrival {
            let delta = now.saturating_duration_since(last).as_micros() as f64;
            self.jitter_us = self.jitter_us * 0.9 + delta * 0.1;
        }
        self.last_arrival = Some(now);

        match header.kind {
            MediaKind::Feedback => {
                let feedback: Feedback = serde_json::from_slice(&plaintext).map_err(|e| {
                    EasyRemoteError::new(ErrorCode::InternalError, format!("bad feedback: {e}"))
                })?;
                self.rtt_us = feedback.rtt_us as f64;
                Ok(Some(MediaEvent::Feedback(feedback)))
            }
            MediaKind::Probe => {
                let nonce = u32::from_be_bytes(
                    plaintext
                        .get(..4)
                        .and_then(|b| b.try_into().ok())
                        .unwrap_or([0; 4]),
                );
                Ok(Some(MediaEvent::Probe {
                    nonce,
                    rtt_echo: true,
                }))
            }
            MediaKind::Handshake | MediaKind::Control => Ok(None),
            MediaKind::Video | MediaKind::Audio => {
                let keyframe = header.fragment_index == 0 && contains_keyframe(&plaintext);
                let (assembler, kind) = if header.kind == MediaKind::Audio {
                    (&mut self.audio_assembler, MediaKind::Audio)
                } else {
                    (&mut self.video_assembler, MediaKind::Video)
                };
                if let Some(assembled) = assembler.push(&header, &plaintext, now_ms, keyframe) {
                    self.on_frame_complete(assembled.frame_id, kind);
                    if kind == MediaKind::Video && keyframe {
                        self.stats.keyframes += 1;
                        self.need_keyframe = false;
                    }
                    self.stats.frames += 1;
                    return Ok(Some(MediaEvent::Frame(ReceivedFrame {
                        frame_id: assembled.frame_id,
                        data: assembled.data.to_vec(),
                        // The first fragment usually carries the SPS/IDR, but if it
                        // was lost the whole reassembled unit is rescanned.
                        keyframe: assembled.keyframe || contains_keyframe(&assembled.data),
                        kind,
                    })));
                }
                Ok(None)
            }
        }
    }

    fn on_frame_complete(&mut self, frame_id: u32, kind: MediaKind) {
        if kind == MediaKind::Audio {
            return;
        }
        if frame_id > self.expected_frame {
            let missing = frame_id - self.expected_frame;
            for id in self.expected_frame..frame_id {
                if self.nack.len() < 64 {
                    self.nack.push_back(id);
                }
            }
            self.stats.frames_lost += missing as u64;
            if missing > 3 {
                self.need_keyframe = true;
            }
        } else if frame_id < self.expected_frame {
            self.stats.frames_late += 1;
        }
        self.expected_frame = frame_id.saturating_add(1);
    }

    /// Expire incomplete access units; call periodically (e.g. every 50 ms).
    pub fn tick(&mut self, now_ms: u64) -> usize {
        self.video_assembler.expire(now_ms) + self.audio_assembler.expire(now_ms)
    }

    /// Build a receiver report. The caller sends it through MediaSender.
    pub fn feedback(&mut self, now_ms: u64) -> Feedback {
        let total_frames = self.stats.frames + self.stats.frames_lost;
        // 总帧数为 0 时没有丢包可言；checked_div 同时覆盖了除零。
        let loss = (self.stats.frames_lost * 1000)
            .checked_div(total_frames)
            .unwrap_or(0) as u16;
        let nack: Vec<u32> = self.nack.drain(..).collect();
        let fb = Feedback {
            highest_seq: self.expected_frame,
            received_bitmap: 0,
            loss_permille: loss.min(1000),
            jitter_us: self.jitter_us as u32,
            rtt_us: self.rtt_us as u32,
            queue_delay_ms: self.queue_delay_ms,
            target_bitrate_kbps: self.target_kbps,
            nack,
            request_keyframe: self.need_keyframe,
        };
        let _ = now_ms;
        self.last_feedback = Instant::now();
        fb
    }

    pub fn request_keyframe(&mut self) {
        self.need_keyframe = true;
    }

    pub fn set_queue_delay(&mut self, ms: u32) {
        self.queue_delay_ms = ms;
    }
}

/// Annex-B scan: does this fragment contain an IDR (type 5) or SPS (type 7)?
pub fn contains_keyframe(data: &[u8]) -> bool {
    let mut i = 0;
    while i + 3 < data.len() {
        if data[i] == 0
            && data[i + 1] == 0
            && (data[i + 2] == 1 || (data[i + 2] == 0 && data[i + 3] == 1))
        {
            let nal_index = if data[i + 2] == 1 { i + 3 } else { i + 4 };
            if let Some(byte) = data.get(nal_index) {
                let nal_type = byte & 0x1f;
                if nal_type == 5 || nal_type == 7 {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

/// Loss-based bitrate controller (AIMD with a receiver ceiling).
#[derive(Debug, Clone)]
pub struct BitrateController {
    min_kbps: u32,
    max_kbps: u32,
    current_kbps: u32,
    last_change: Instant,
}

impl BitrateController {
    pub fn new(min_kbps: u32, max_kbps: u32) -> Self {
        let min = min_kbps.max(100);
        let max = max_kbps.max(min);
        Self {
            min_kbps: min,
            max_kbps: max,
            current_kbps: (min + max) / 2,
            last_change: Instant::now(),
        }
    }

    pub fn current_kbps(&self) -> u32 {
        self.current_kbps
    }

    /// Apply a receiver report and return the new target bitrate.
    pub fn on_feedback(&mut self, feedback: &Feedback) -> u32 {
        let now = Instant::now();
        let since = now.saturating_duration_since(self.last_change);
        if feedback.loss_permille >= 30 {
            let reduced = (self.current_kbps as f64 * 0.80) as u32;
            self.current_kbps = reduced.max(self.min_kbps);
            self.last_change = now;
        } else if feedback.loss_permille <= 5 && since >= Duration::from_millis(500) {
            let step = (self.current_kbps / 20).max(64);
            self.current_kbps = (self.current_kbps + step).min(self.max_kbps);
            self.last_change = now;
        }
        // A receiver-side ceiling always wins, so a slow decoder does not get
        // flooded just because the network is clean.
        if feedback.target_bitrate_kbps > 0 {
            self.current_kbps = self
                .current_kbps
                .min(feedback.target_bitrate_kbps)
                .max(self.min_kbps);
        }
        self.current_kbps
    }
}

/// Request a keyframe after a path change, because the new path missed the
/// reference frames.
pub fn needs_keyframe_on_path_change() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use er_crypto::record::SymmetricKey;

    /// Video and audio must use different nonce prefixes; the helpers mirror the
    /// production key schedule.
    fn ciphers(byte: u8) -> (PacketSender, PacketSender, PacketReceiver, PacketReceiver) {
        let key = SymmetricKey([byte; 32]);
        let (v, a) = ([1u8, 2, 3, 4], [1u8, 2, 3, 5]);
        (
            PacketSender::new(&key, v),
            PacketSender::new(&key, a),
            PacketReceiver::new(&key, v),
            PacketReceiver::new(&key, a),
        )
    }

    fn dummy_socket() -> (Arc<UdpSocket>, Arc<UdpSocket>) {
        let a = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let b = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        a.set_nonblocking(true).unwrap();
        b.set_nonblocking(true).unwrap();
        (
            Arc::new(UdpSocket::from_std(a).unwrap()),
            Arc::new(UdpSocket::from_std(b).unwrap()),
        )
    }

    #[tokio::test]
    async fn frames_survive_the_loopback_path() {
        let (socket_a, socket_b) = dummy_socket();
        let dest = Dest::Direct(socket_b.local_addr().unwrap());
        let (video_tx, audio_tx, video_rx, audio_rx) = ciphers(9);
        let mut sender = MediaSender::new(socket_a, dest, video_tx, audio_tx, 0xABCD);
        let mut receiver = MediaReceiver::new(0xABCD, video_rx, audio_rx);

        // Build a fake IDR access unit: start code + NAL type 5.
        let mut frame = vec![0, 0, 0, 1, 0x65];
        frame.extend(std::iter::repeat_n(7u8, 5000));
        let report = sender
            .send_frame(MediaKind::Video, &frame, true)
            .await
            .unwrap();
        assert!(report.packets >= 4);

        let mut buf = vec![0u8; 2048];
        let mut assembled = None;
        for _ in 0..report.packets {
            let (n, _) = socket_b.recv_from(&mut buf).await.unwrap();
            if let Some(MediaEvent::Frame(f)) = receiver.push(&buf[..n], 0).unwrap() {
                assembled = Some(f);
            }
        }
        let received = assembled.expect("frame assembled");
        assert_eq!(received.data, frame);
        assert!(received.keyframe);
        assert_eq!(received.kind, MediaKind::Video);
    }

    #[tokio::test]
    async fn duplicate_datagrams_are_rejected() {
        let (socket_a, socket_b) = dummy_socket();
        let dest = Dest::Direct(socket_b.local_addr().unwrap());
        let (video_tx, audio_tx, video_rx, audio_rx) = ciphers(10);
        let mut sender = MediaSender::new(socket_a, dest, video_tx, audio_tx, 7);
        let mut receiver = MediaReceiver::new(7, video_rx, audio_rx);
        let frame = vec![1u8; 100];
        sender
            .send_frame(MediaKind::Video, &frame, false)
            .await
            .unwrap();
        let mut buf = vec![0u8; 2048];
        let (n, _) = socket_b.recv_from(&mut buf).await.unwrap();
        receiver.push(&buf[..n], 0).unwrap();
        receiver.push(&buf[..n], 0).unwrap();
        assert_eq!(receiver.stats().replay_rejected, 1);
    }

    #[tokio::test]
    async fn lost_fragment_requests_retransmission() {
        let (socket_a, socket_b) = dummy_socket();
        let dest = Dest::Direct(socket_b.local_addr().unwrap());
        let (video_tx, audio_tx, video_rx, audio_rx) = ciphers(11);
        let mut sender = MediaSender::new(socket_a, dest, video_tx, audio_tx, 3);
        let mut receiver = MediaReceiver::new(3, video_rx, audio_rx);

        let mut buf = vec![0u8; 2048];
        let frame1 = vec![2u8; 3000];
        let report1 = sender
            .send_frame(MediaKind::Video, &frame1, false)
            .await
            .unwrap();
        let mut assembled = 0;
        for _ in 0..report1.packets {
            let (n, _) = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                socket_b.recv_from(&mut buf),
            )
            .await
            .expect("frame 1 fragment")
            .unwrap();
            if receiver.push(&buf[..n], 0).unwrap().is_some() {
                assembled += 1;
            }
        }
        assert_eq!(assembled, 1);

        // Frame 2 loses every fragment except the first one.
        let frame2 = vec![3u8; 3000];
        let report2 = sender
            .send_frame(MediaKind::Video, &frame2, false)
            .await
            .unwrap();
        assert!(report2.packets >= 2);
        for i in 0..report2.packets {
            let (n, _) = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                socket_b.recv_from(&mut buf),
            )
            .await
            .expect("frame 2 fragment")
            .unwrap();
            if i == 0 {
                assert!(receiver.push(&buf[..n], 0).unwrap().is_none());
            }
        }

        // Frame 3 completes, which is when the gap is noticed.
        let frame3 = vec![4u8; 10];
        let report3 = sender
            .send_frame(MediaKind::Video, &frame3, false)
            .await
            .unwrap();
        for _ in 0..report3.packets {
            let (n, _) = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                socket_b.recv_from(&mut buf),
            )
            .await
            .expect("frame 3 fragment")
            .unwrap();
            receiver.push(&buf[..n], 0).unwrap();
        }

        let feedback = receiver.feedback(0);
        assert!(!feedback.nack.is_empty(), "missing frame must be NACKed");
        assert!(feedback.loss_permille > 0);
        assert!(receiver.stats().frames_lost >= 1);
    }

    #[test]
    fn bitrate_controller_reduces_on_loss_and_recovers() {
        let mut controller = BitrateController::new(2000, 20_000);
        let start = controller.current_kbps();
        let fb = Feedback {
            loss_permille: 120,
            ..Default::default()
        };
        let after_loss = controller.on_feedback(&fb);
        assert!(after_loss < start);
        // Clean feedback cannot raise it immediately (cooldown).
        let clean = Feedback {
            loss_permille: 0,
            ..Default::default()
        };
        let after_clean = controller.on_feedback(&clean);
        assert_eq!(after_clean, after_loss);
        // Receiver ceiling wins.
        let limited = Feedback {
            loss_permille: 0,
            target_bitrate_kbps: 2500,
            ..Default::default()
        };
        assert_eq!(controller.on_feedback(&limited), 2500);
    }

    #[test]
    fn bitrate_controller_respects_bounds() {
        let mut controller = BitrateController::new(1000, 4000);
        for _ in 0..100 {
            controller.on_feedback(&Feedback {
                loss_permille: 500,
                ..Default::default()
            });
        }
        assert_eq!(controller.current_kbps(), 1000);
    }

    #[test]
    fn keyframe_detection() {
        assert!(contains_keyframe(&[0, 0, 0, 1, 0x65, 0x88]));
        assert!(contains_keyframe(&[0, 0, 1, 0x67, 0x42]));
        assert!(!contains_keyframe(&[0, 0, 0, 1, 0x41, 0x9a]));
        assert!(!contains_keyframe(&[1, 2, 3, 4, 5]));
        assert!(contains_keyframe(&[
            0x00, 0x00, 0x00, 0x01, 0x41, 0x00, 0x00, 0x00, 0x01, 0x65
        ]));
    }
}
