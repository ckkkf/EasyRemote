//! Media datagram format and frame fragment reassembly.
//!
//! Video and audio travel as authenticated datagrams in MediaHeader containers.
//! The header is plaintext metadata (sequence numbers must stay visible for loss
//! detection on the relay path), the body is AEAD ciphertext produced by the
//! caller in er-transport.
//!
//! Header layout (20 bytes):
//!
//! | offset | size | field                           |
//! |--------|------|---------------------------------|
//! | 0      | 2    | magic 0x45 0x52                 |
//! | 2      | 1    | version (1)                     |
//! | 3      | 1    | kind                            |
//! | 4      | 4    | session tag (low 32 bits of id) |
//! | 8      | 4    | packet sequence (per kind)      |
//! | 12     | 4    | frame id                        |
//! | 16     | 2    | fragment index                  |
//! | 18     | 2    | fragment count                  |

use bytes::{Buf, BufMut, Bytes, BytesMut};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MEDIA_MAGIC: [u8; 2] = [0x45, 0x52];
pub const MEDIA_VERSION: u8 = 1;
pub const MEDIA_HEADER_LEN: usize = 20;
/// Conservative payload ceiling so a datagram never needs IP fragmentation on a
/// 1500-byte MTU path (20 header + 16 AEAD tag + payload).
pub const MAX_DATAGRAM: usize = 1200;
/// Maximum fragments per access unit.
pub const MAX_FRAGMENTS: u16 = 4096;
/// Floor for the reassembly budget of an access unit.
pub const REASSEMBLY_TIMEOUT_MS: u64 = 250;
/// Additional reassembly budget per fragment.
///
/// The fixed 250 ms floor fits a P-frame, but a keyframe at screen resolution
/// is two orders of magnitude larger: 1646x926 at ~2 Mbit/s is routinely
/// 100-250 fragments and takes several hundred milliseconds to arrive. A flat
/// timeout therefore expires exactly the access units a decoder cannot live
/// without while small P-frames reassemble fine - the receiver reports frames
/// but zero keyframes. The budget grows with the fragment count instead.
pub const REASSEMBLY_PER_FRAGMENT_MS: u64 = 20;

/// How long a partially received access unit may wait for its fragments.
pub fn reassembly_budget_ms(fragment_count: u16) -> u64 {
    REASSEMBLY_TIMEOUT_MS.max(fragment_count as u64 * REASSEMBLY_PER_FRAGMENT_MS)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum MediaKind {
    Video = 1,
    Audio = 2,
    /// Receiver report: loss bitmap, arrival timing, RTT estimate.
    Feedback = 3,
    /// Sender probe used for path MTU and RTT measurement.
    Probe = 4,
    /// Noise handshake message (plaintext body, see er-agent::session).
    Handshake = 5,
    /// AEAD-sealed reliable-stream packet (control, clipboard, files).
    Control = 6,
}

impl MediaKind {
    pub fn from_u8(value: u8) -> Result<Self> {
        Ok(match value {
            1 => MediaKind::Video,
            2 => MediaKind::Audio,
            3 => MediaKind::Feedback,
            4 => MediaKind::Probe,
            5 => MediaKind::Handshake,
            6 => MediaKind::Control,
            other => {
                return Err(EasyRemoteError::new(
                    ErrorCode::SessionVersionMismatch,
                    format!("unknown media kind {other}"),
                ))
            }
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaHeader {
    pub kind: MediaKind,
    pub session_tag: u32,
    pub seq: u32,
    pub frame_id: u32,
    pub fragment_index: u16,
    pub fragment_count: u16,
}

impl MediaHeader {
    pub fn encode(&self, buf: &mut BytesMut) {
        buf.put_slice(&MEDIA_MAGIC);
        buf.put_u8(MEDIA_VERSION);
        buf.put_u8(self.kind as u8);
        buf.put_u32(self.session_tag);
        buf.put_u32(self.seq);
        buf.put_u32(self.frame_id);
        buf.put_u16(self.fragment_index);
        buf.put_u16(self.fragment_count);
    }

    pub fn encode_vec(&self) -> BytesMut {
        let mut buf = BytesMut::with_capacity(MEDIA_HEADER_LEN);
        self.encode(&mut buf);
        buf
    }

    pub fn decode(mut buf: Bytes) -> Result<(Self, Bytes)> {
        if buf.len() < MEDIA_HEADER_LEN {
            return Err(EasyRemoteError::new(
                ErrorCode::NetPacketAuthFailed,
                "datagram truncated",
            ));
        }
        if buf[0..2] != MEDIA_MAGIC {
            return Err(EasyRemoteError::new(
                ErrorCode::NetPacketAuthFailed,
                "bad datagram magic",
            ));
        }
        if buf[2] != MEDIA_VERSION {
            return Err(EasyRemoteError::new(
                ErrorCode::SessionVersionMismatch,
                format!("unsupported media version {}", buf[2]),
            ));
        }
        let kind = MediaKind::from_u8(buf[3])?;
        buf.advance(4);
        let session_tag = buf.get_u32();
        let seq = buf.get_u32();
        let frame_id = buf.get_u32();
        let fragment_index = buf.get_u16();
        let fragment_count = buf.get_u16();
        if fragment_count == 0 || fragment_index >= fragment_count {
            return Err(EasyRemoteError::new(
                ErrorCode::NetPacketAuthFailed,
                "invalid fragment index",
            ));
        }
        if fragment_count > MAX_FRAGMENTS {
            return Err(EasyRemoteError::new(
                ErrorCode::NetMtuExceeded,
                "too many fragments",
            ));
        }
        Ok((
            Self {
                kind,
                session_tag,
                seq,
                frame_id,
                fragment_index,
                fragment_count,
            },
            buf,
        ))
    }
}

/// Receiver feedback carried in periodic Feedback datagrams (JSON, small).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Feedback {
    /// Highest contiguous sequence number received per kind.
    pub highest_seq: u32,
    /// Bitmap of the 64 packets below highest_seq (bit 0 = highest_seq-1).
    pub received_bitmap: u64,
    /// Fraction of lost packets observed in the last report window, per mille.
    pub loss_permille: u16,
    /// Smoothed inter-arrival jitter in microseconds.
    pub jitter_us: u32,
    /// Round-trip time estimate in microseconds.
    pub rtt_us: u32,
    /// Receiver-side decode queue depth in milliseconds.
    pub queue_delay_ms: u32,
    /// Requested bitrate computed by the receiver's congestion controller.
    pub target_bitrate_kbps: u32,
    /// Frame ids the receiver is missing and wants retransmitted.
    pub nack: Vec<u32>,
    /// True when the receiver's decoder needs a fresh keyframe.
    pub request_keyframe: bool,
}

/// Reassembles fragments of a single access unit.
#[derive(Debug, Default)]
pub struct FrameAssembler {
    frames: BTreeMap<u32, PartialFrame>,
    dropped: u64,
}

#[derive(Debug)]
struct PartialFrame {
    expected: u16,
    received: u16,
    payload: Vec<u8>,
    offsets: Vec<Option<(usize, usize)>>,
    first_seen_ms: u64,
    keyframe: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssembledFrame {
    pub frame_id: u32,
    pub data: Bytes,
    pub keyframe: bool,
}

impl FrameAssembler {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Feed one fragment. Returns a frame when the access unit is complete.
    pub fn push(
        &mut self,
        header: &MediaHeader,
        payload: &[u8],
        now_ms: u64,
        keyframe: bool,
    ) -> Option<AssembledFrame> {
        let entry = self
            .frames
            .entry(header.frame_id)
            .or_insert_with(|| PartialFrame {
                expected: header.fragment_count,
                received: 0,
                payload: Vec::new(),
                offsets: vec![None; header.fragment_count as usize],
                first_seen_ms: now_ms,
                keyframe,
            });
        if entry.expected != header.fragment_count {
            self.frames.remove(&header.frame_id);
            self.dropped += 1;
            return None;
        }
        let idx = header.fragment_index as usize;
        if entry.offsets[idx].is_none() {
            entry.offsets[idx] = Some((entry.payload.len(), payload.len()));
            entry.payload.extend_from_slice(payload);
            entry.received += 1;
        }
        if entry.received == entry.expected {
            // 上面刚按 frame_id 拿到过 entry，这里 remove 必然成功；
            // 用 ? 处理 None，避免请求路径上出现 expect。
            let frame = self.frames.remove(&header.frame_id)?;
            let mut out = Vec::with_capacity(frame.payload.len());
            for (start, len) in frame.offsets.iter().flatten() {
                out.extend_from_slice(&frame.payload[*start..*start + *len]);
            }
            return Some(AssembledFrame {
                frame_id: header.frame_id,
                data: Bytes::from(out),
                keyframe: frame.keyframe,
            });
        }
        None
    }

    /// Drop frames that are older than their reassembly budget.
    pub fn expire(&mut self, now_ms: u64) -> usize {
        let before = self.frames.len();
        self.frames.retain(|_, f| {
            now_ms.saturating_sub(f.first_seen_ms) <= reassembly_budget_ms(f.expected)
        });
        let expired = before - self.frames.len();
        self.dropped += expired as u64;
        expired
    }

    pub fn pending(&self) -> usize {
        self.frames.len()
    }

    /// Frame ids waiting for fragments (used by the diagnostics page and by the
    /// retransmission logic).
    pub fn pending_ids(&self) -> Vec<u32> {
        self.frames.keys().copied().collect()
    }

    pub fn reset(&mut self) {
        self.dropped += self.frames.len() as u64;
        self.frames.clear();
    }
}

/// Split an access unit into MTU-sized fragments.
pub fn fragment_frame(
    frame_id: u32,
    data: &[u8],
    max_payload: usize,
    start_seq: u32,
    session_tag: u32,
    kind: MediaKind,
) -> Vec<(MediaHeader, Bytes)> {
    assert!(max_payload > 0);
    let count = data.len().div_ceil(max_payload).max(1);
    assert!(
        count <= MAX_FRAGMENTS as usize,
        "access unit exceeds MAX_FRAGMENTS"
    );
    let mut out = Vec::with_capacity(count);
    for (i, chunk) in data.chunks(max_payload).enumerate() {
        let header = MediaHeader {
            kind,
            session_tag,
            seq: start_seq + i as u32,
            frame_id,
            fragment_index: i as u16,
            fragment_count: count as u16,
        };
        out.push((header, Bytes::copy_from_slice(chunk)));
    }
    if data.is_empty() {
        out.push((
            MediaHeader {
                kind,
                session_tag,
                seq: start_seq,
                frame_id,
                fragment_index: 0,
                fragment_count: 1,
            },
            Bytes::new(),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(frame_id: u32, idx: u16, count: u16) -> MediaHeader {
        MediaHeader {
            kind: MediaKind::Video,
            session_tag: 0xDEAD_BEEF,
            seq: frame_id * 10 + idx as u32,
            frame_id,
            fragment_index: idx,
            fragment_count: count,
        }
    }

    #[test]
    fn header_roundtrip() {
        let h = header(7, 1, 3);
        let bytes = h.encode_vec().freeze();
        assert_eq!(bytes.len(), MEDIA_HEADER_LEN);
        let (decoded, rest) = MediaHeader::decode(bytes).unwrap();
        assert_eq!(decoded, h);
        assert!(rest.is_empty());
    }

    #[test]
    fn header_rejects_bad_fragment_count() {
        let h = MediaHeader {
            fragment_index: 2,
            fragment_count: 2,
            ..header(1, 0, 2)
        };
        let bytes = h.encode_vec().freeze();
        let err = MediaHeader::decode(bytes).unwrap_err();
        assert_eq!(err.code, ErrorCode::NetPacketAuthFailed);
    }

    #[test]
    fn fragment_and_reassemble() {
        let data: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
        let fragments = fragment_frame(42, &data, 1200, 100, 0x1122_3344, MediaKind::Video);
        assert_eq!(fragments.len(), 5);
        let mut assembler = FrameAssembler::new();
        let mut assembled = None;
        for (h, payload) in fragments.iter().rev() {
            if let Some(frame) = assembler.push(h, payload, 0, true) {
                assembled = Some(frame);
            }
        }
        let frame = assembled.expect("frame completes");
        assert_eq!(frame.data.as_ref(), data.as_slice());
        assert_eq!(frame.frame_id, 42);
        assert!(frame.keyframe);
        assert_eq!(assembler.pending(), 0);
    }

    #[test]
    fn duplicate_fragments_are_ignored() {
        let data = vec![7u8; 2500];
        let fragments = fragment_frame(1, &data, 1000, 0, 1, MediaKind::Video);
        let mut assembler = FrameAssembler::new();
        let (h0, p0) = &fragments[0];
        assert!(assembler.push(h0, p0, 0, false).is_none());
        assert!(assembler.push(h0, p0, 0, false).is_none());
        assert_eq!(assembler.pending(), 1);
    }

    #[test]
    fn incomplete_frames_expire() {
        let mut assembler = FrameAssembler::new();
        let fragments = fragment_frame(9, &[1u8; 100], 50, 0, 1, MediaKind::Video);
        let (h, p) = &fragments[0];
        assert!(assembler.push(h, p, 10, false).is_none());
        assert_eq!(assembler.expire(10 + REASSEMBLY_TIMEOUT_MS + 1), 1);
        assert_eq!(assembler.dropped(), 1);
        assert_eq!(assembler.pending(), 0);
    }

    /// A keyframe-sized access unit must not be dropped while its fragments are
    /// still arriving: that is how a receiver ends up with frames but no IDR.
    #[test]
    fn large_access_units_get_a_longer_reassembly_budget() {
        let data = vec![7u8; 60 * 1000]; // 60 fragments
        let fragments = fragment_frame(11, &data, 1000, 0, 1, MediaKind::Video);
        assert_eq!(fragments.len(), 60);
        let mut assembler = FrameAssembler::new();
        let (first_header, first_payload) = &fragments[0];
        assert!(assembler
            .push(first_header, first_payload, 0, true)
            .is_none());

        // 300 ms: past the flat floor, inside the per-fragment budget.
        assert_eq!(assembler.expire(300), 0);
        assert_eq!(assembler.pending(), 1);
        for (header, payload) in &fragments[1..] {
            if let Some(frame) = assembler.push(header, payload, 300, false) {
                assert_eq!(frame.data.len(), data.len());
                assert!(frame.keyframe, "the keyframe flag is kept");
                return;
            }
        }
        panic!("the frame never completed");
    }

    #[test]
    fn a_stalled_large_frame_still_expires() {
        let data = vec![0u8; 20 * 1000]; // 20 fragments -> 400 ms budget
        let fragments = fragment_frame(12, &data, 1000, 0, 1, MediaKind::Video);
        let mut assembler = FrameAssembler::new();
        let (header, payload) = &fragments[0];
        assembler.push(header, payload, 0, true);
        let budget = reassembly_budget_ms(fragments.len() as u16);
        assert_eq!(
            budget,
            (fragments.len() as u64) * REASSEMBLY_PER_FRAGMENT_MS
        );
        assert_eq!(assembler.expire(budget + 1), 1);
    }

    #[test]
    fn empty_frame_is_one_empty_fragment() {
        let fragments = fragment_frame(3, &[], 1200, 0, 1, MediaKind::Video);
        assert_eq!(fragments.len(), 1);
        assert!(fragments[0].1.is_empty());
    }

    #[test]
    fn feedback_json_is_stable() {
        let fb = Feedback {
            highest_seq: 900,
            received_bitmap: 0b1010,
            loss_permille: 12,
            jitter_us: 1800,
            rtt_us: 24_000,
            queue_delay_ms: 8,
            target_bitrate_kbps: 8500,
            nack: vec![901, 905],
            request_keyframe: false,
        };
        let json = serde_json::to_string(&fb).unwrap();
        let back: Feedback = serde_json::from_str(&json).unwrap();
        assert_eq!(fb, back);
    }
}
