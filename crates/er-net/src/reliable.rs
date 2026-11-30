//! Minimal reliable byte stream over unordered, lossy datagrams.
//!
//! Why not TCP/QUIC: the media path is UDP (that is what survives NAT traversal),
//! and EasyRemote must move control messages and file bytes over the same
//! hole-punched path without a second traversal. Rather than depend on a large
//! QUIC stack, the reliable layer here is deliberately small and testable:
//!
//! * sender: segments the byte stream, keeps a bounded window in flight, retries
//!   on timeout with exponential backoff;
//! * receiver: reassembles by stream offset, reports contiguous progress plus a
//!   bitmap of received segments beyond it;
//! * the layer is transport-agnostic and carries no encryption: callers wrap each
//!   packet in AEAD with a fresh sequence number (retransmissions must never
//!   reuse a nonce).
//!
//! Packet body layout (plaintext handed to the caller):
//!
//! | type | fields                                                    |
//! |------|-----------------------------------------------------------|
//! | 1    | offset u64, len u16, payload                              |
//! | 2    | ack_offset u64, bitmap u64, max_packet u16                |

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

/// Payload ceiling for one reliable packet (fits a 1200-byte datagram after the
/// media header, the AEAD tag and the reliable header).
pub const RELIABLE_MAX_PAYLOAD: usize = 1100;

const TYPE_DATA: u8 = 1;
const TYPE_ACK: u8 = 2;
/// Reliable header size for DATA packets.
pub const DATA_HEADER_LEN: usize = 11;
/// Reliable header size for ACK packets.
pub const ACK_LEN: usize = 19;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReliableConfig {
    pub max_payload: usize,
    /// Segments allowed in flight.
    pub window: usize,
    pub rto: Duration,
    pub max_retries: u32,
}

impl Default for ReliableConfig {
    fn default() -> Self {
        Self {
            max_payload: RELIABLE_MAX_PAYLOAD,
            window: 64,
            rto: Duration::from_millis(180),
            max_retries: 12,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ack {
    /// Next contiguous stream offset the receiver expects.
    pub ack_offset: u64,
    /// Bit i set means "ack_offset + i * max_payload" already arrived.
    pub bitmap: u64,
    pub max_payload: u16,
}

impl Ack {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(ACK_LEN);
        out.push(TYPE_ACK);
        out.extend_from_slice(&self.ack_offset.to_be_bytes());
        out.extend_from_slice(&self.bitmap.to_be_bytes());
        out.extend_from_slice(&self.max_payload.to_be_bytes());
        out
    }

    pub fn decode(body: &[u8]) -> Option<Self> {
        if body.len() < ACK_LEN || body[0] != TYPE_ACK {
            return None;
        }
        let ack_offset = u64::from_be_bytes(body[1..9].try_into().ok()?);
        let bitmap = u64::from_be_bytes(body[9..17].try_into().ok()?);
        let max_payload = u16::from_be_bytes(body[17..19].try_into().ok()?);
        Some(Self {
            ack_offset,
            bitmap,
            max_payload,
        })
    }
}

#[derive(Debug, Clone)]
struct Inflight {
    offset: u64,
    data: Vec<u8>,
    sent_at: Instant,
    retries: u32,
}

/// Sending half of the reliable stream.
#[derive(Debug)]
pub struct ReliableSender {
    config: ReliableConfig,
    pending: VecDeque<u8>,
    pending_base: u64,
    next_offset: u64,
    inflight: VecDeque<Inflight>,
    /// Highest contiguous offset acknowledged by the peer.
    acked_offset: u64,
    retries_exhausted: bool,
    sent_packets: u64,
}

impl ReliableSender {
    pub fn new(config: ReliableConfig) -> Self {
        Self {
            config,
            pending: VecDeque::new(),
            pending_base: 0,
            next_offset: 0,
            inflight: VecDeque::new(),
            acked_offset: 0,
            retries_exhausted: false,
            sent_packets: 0,
        }
    }

    pub fn enqueue(&mut self, bytes: &[u8]) {
        self.pending.extend(bytes.iter().copied());
    }

    pub fn buffered(&self) -> usize {
        self.pending.len()
    }

    pub fn acked_offset(&self) -> u64 {
        self.acked_offset
    }

    pub fn retries_exhausted(&self) -> bool {
        self.retries_exhausted
    }

    pub fn sent_packets(&self) -> u64 {
        self.sent_packets
    }

    pub fn is_idle(&self) -> bool {
        self.pending.is_empty() && self.inflight.is_empty()
    }

    /// Produce packets to transmit now (new data + retransmissions).
    pub fn poll(&mut self, now: Instant) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        // Retransmissions first: they unblock the receiver.
        for item in self.inflight.iter_mut() {
            let backoff = self.config.rto.saturating_mul(1 << item.retries.min(6));
            if now.duration_since(item.sent_at) >= backoff {
                if item.retries >= self.config.max_retries {
                    self.retries_exhausted = true;
                    continue;
                }
                item.retries += 1;
                item.sent_at = now;
                out.push(encode_data(item.offset, &item.data));
                self.sent_packets += 1;
            }
        }
        // New data, bounded by the window.
        while self.inflight.len() < self.config.window && !self.pending.is_empty() {
            let take = self.pending.len().min(self.config.max_payload);
            let chunk: Vec<u8> = self.pending.drain(..take).collect();
            let offset = self.pending_base;
            self.pending_base += take as u64;
            self.next_offset = self.pending_base;
            out.push(encode_data(offset, &chunk));
            self.sent_packets += 1;
            self.inflight.push_back(Inflight {
                offset,
                data: chunk,
                sent_at: now,
                retries: 0,
            });
        }
        out
    }

    /// Apply a receiver acknowledgement.
    pub fn on_ack(&mut self, ack: &Ack) -> usize {
        let before = self.inflight.len();
        let max_payload = ack.max_payload.max(1) as u64;
        self.inflight.retain(|item| {
            if item.offset < ack.ack_offset {
                return false;
            }
            let delta = item.offset - ack.ack_offset;
            if delta.is_multiple_of(max_payload) {
                let index = delta / max_payload;
                if (1..64).contains(&index) {
                    let seen = ack.bitmap & (1 << (index - 1)) != 0;
                    if seen {
                        return false;
                    }
                }
            }
            true
        });
        self.acked_offset = self.acked_offset.max(ack.ack_offset);
        before - self.inflight.len()
    }

    /// Bytes enqueued but not yet acknowledged.
    pub fn in_flight_bytes(&self) -> u64 {
        self.inflight.iter().map(|i| i.data.len() as u64).sum()
    }
}

fn encode_data(offset: u64, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(DATA_HEADER_LEN + data.len());
    out.push(TYPE_DATA);
    out.extend_from_slice(&offset.to_be_bytes());
    out.extend_from_slice(&(data.len() as u16).to_be_bytes());
    out.extend_from_slice(data);
    out
}

pub fn decode_data(body: &[u8]) -> Option<(u64, &[u8])> {
    if body.len() < DATA_HEADER_LEN || body[0] != TYPE_DATA {
        return None;
    }
    let offset = u64::from_be_bytes(body[1..9].try_into().ok()?);
    let len = u16::from_be_bytes(body[9..11].try_into().ok()?) as usize;
    if body.len() < DATA_HEADER_LEN + len {
        return None;
    }
    Some((offset, &body[DATA_HEADER_LEN..DATA_HEADER_LEN + len]))
}

/// Receiving half: reassembles by offset and exposes a contiguous stream.
#[derive(Debug)]
pub struct ReliableReceiver {
    config: ReliableConfig,
    expected: u64,
    out_of_order: BTreeMap<u64, Vec<u8>>,
    stream: VecDeque<u8>,
    received_max: u64,
    duplicate_packets: u64,
}

impl ReliableReceiver {
    pub fn new(config: ReliableConfig) -> Self {
        Self {
            config,
            expected: 0,
            out_of_order: BTreeMap::new(),
            stream: VecDeque::new(),
            received_max: 0,
            duplicate_packets: 0,
        }
    }

    pub fn expected_offset(&self) -> u64 {
        self.expected
    }

    pub fn duplicates(&self) -> u64 {
        self.duplicate_packets
    }

    /// Accept a DATA body and return the acknowledgement to send back.
    pub fn on_data(&mut self, body: &[u8]) -> Option<Ack> {
        let (offset, data) = decode_data(body)?;
        if offset + data.len() as u64 <= self.expected {
            self.duplicate_packets += 1;
        } else if offset == self.expected {
            self.stream.extend(data.iter().copied());
            self.expected += data.len() as u64;
            self.received_max = self.received_max.max(self.expected);
            // Drain any contiguous segments that were waiting.
            loop {
                let next = self.expected;
                let Some(entry) = self.out_of_order.remove(&next) else {
                    break;
                };
                self.stream.extend(entry.iter().copied());
                self.expected += entry.len() as u64;
                self.received_max = self.received_max.max(self.expected);
            }
        } else if offset > self.expected {
            if self.out_of_order.len() < self.config.window * 2 {
                self.out_of_order.insert(offset, data.to_vec());
                self.received_max = self.received_max.max(offset + data.len() as u64);
            } else {
                self.duplicate_packets += 1;
            }
        }
        Some(self.current_ack())
    }

    pub fn current_ack(&self) -> Ack {
        let max_payload = self.config.max_payload as u64;
        let mut bitmap = 0u64;
        for i in 0..64u64 {
            let probe = self.expected + i * max_payload;
            if probe >= self.received_max {
                break;
            }
            if i == 0 {
                continue;
            }
            let present = self.out_of_order.keys().any(|offset| *offset == probe);
            if present {
                bitmap |= 1 << (i - 1);
            }
        }
        Ack {
            ack_offset: self.expected,
            bitmap,
            max_payload: max_payload as u16,
        }
    }

    /// Take all currently contiguous bytes.
    pub fn read(&mut self) -> Vec<u8> {
        self.stream.drain(..).collect()
    }

    pub fn available(&self) -> usize {
        self.stream.len()
    }

    pub fn buffered_out_of_order(&self) -> usize {
        self.out_of_order.len()
    }
}

/// Frame-level helper: pull complete er-proto frames out of the byte stream.
#[derive(Debug, Default)]
pub struct FrameReader {
    buffer: Vec<u8>,
}

impl FrameReader {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    /// Pop one complete frame if available.
    pub fn next_frame(&mut self) -> Option<er_proto::Frame> {
        if self.buffer.len() < er_proto::framing::HEADER_LEN {
            return None;
        }
        let (_, len) = er_proto::framing::Frame::peek_header(&self.buffer[..8]).ok()?;
        let total = er_proto::framing::HEADER_LEN + len;
        if self.buffer.len() < total {
            return None;
        }
        let raw: Vec<u8> = self.buffer.drain(..total).collect();
        er_proto::framing::Frame::decode(bytes::Bytes::from(raw)).ok()
    }

    pub fn pending_bytes(&self) -> usize {
        self.buffer.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> ReliableConfig {
        ReliableConfig {
            max_payload: 64,
            window: 8,
            rto: Duration::from_millis(50),
            max_retries: 8,
        }
    }

    /// Drive sender -> receiver, dropping the packets whose index is in drop_idx.
    fn transfer(payload: &[u8], drop_first_round: &[usize]) -> Vec<u8> {
        let cfg = config();
        let mut sender = ReliableSender::new(cfg.clone());
        let mut receiver = ReliableReceiver::new(cfg.clone());
        sender.enqueue(payload);
        let mut now = Instant::now();
        let mut delivered = Vec::new();
        let mut rounds = 0;
        while !sender.is_idle() && rounds < 200 {
            let packets = sender.poll(now);
            for (i, packet) in packets.iter().enumerate() {
                if rounds == 0 && drop_first_round.contains(&i) {
                    continue;
                }
                if let Some(ack) = receiver.on_data(packet) {
                    sender.on_ack(&ack);
                }
            }
            delivered.extend(receiver.read());
            now += Duration::from_millis(60);
            rounds += 1;
        }
        delivered
    }

    #[test]
    fn delivers_in_order_across_segments() {
        let payload: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
        let out = transfer(&payload, &[]);
        assert_eq!(out, payload);
    }

    #[test]
    fn retransmits_dropped_segments() {
        let payload: Vec<u8> = (0..1000u32).map(|i| (i % 97) as u8).collect();
        let out = transfer(&payload, &[2, 5]);
        assert_eq!(out, payload);
    }

    #[test]
    fn handles_reordering() {
        let cfg = config();
        let mut sender = ReliableSender::new(cfg.clone());
        let mut receiver = ReliableReceiver::new(cfg.clone());
        sender.enqueue(&[9u8; 200]);
        let mut packets = sender.poll(Instant::now());
        packets.reverse();
        let mut out = Vec::new();
        for packet in &packets {
            if let Some(ack) = receiver.on_data(packet) {
                sender.on_ack(&ack);
            }
            out.extend(receiver.read());
        }
        assert_eq!(out, vec![9u8; 200]);
    }

    #[test]
    fn duplicate_segments_are_counted_not_redelivered() {
        let cfg = config();
        let mut receiver = ReliableReceiver::new(cfg);
        let packet = encode_data(0, b"hello");
        receiver.on_data(&packet).unwrap();
        receiver.on_data(&packet).unwrap();
        assert_eq!(receiver.read(), b"hello");
        assert_eq!(receiver.duplicates(), 1);
    }

    #[test]
    fn acks_partial_window() {
        let cfg = config();
        let mut receiver = ReliableReceiver::new(cfg);
        let first = encode_data(0, &[1u8; 64]);
        let third = encode_data(128, &[3u8; 64]);
        receiver.on_data(&first).unwrap();
        let ack = receiver.on_data(&third).unwrap();
        assert_eq!(ack.ack_offset, 64);
        // Segment at 128 is present, so bit 0 (64 + 1 * 64) is set.
        assert_eq!(ack.bitmap & 1, 1);
    }

    #[test]
    fn window_limits_in_flight_packets() {
        let cfg = config();
        let mut sender = ReliableSender::new(cfg.clone());
        sender.enqueue(&vec![0u8; 64 * 20]);
        let packets = sender.poll(Instant::now());
        assert_eq!(packets.len(), cfg.window);
    }

    #[test]
    fn retries_are_bounded() {
        let cfg = ReliableConfig {
            max_payload: 64,
            window: 4,
            rto: Duration::from_millis(10),
            max_retries: 3,
        };
        let mut sender = ReliableSender::new(cfg);
        sender.enqueue(b"payload");
        let mut now = Instant::now();
        for _ in 0..10 {
            sender.poll(now);
            now += Duration::from_millis(500);
        }
        assert!(sender.retries_exhausted());
    }

    #[test]
    fn frame_reader_recovers_frames_from_split_stream() {
        use bytes::Bytes;
        let frame =
            er_proto::framing::Frame::new(er_proto::framing::FrameKind::Control, b"abc".to_vec());
        let encoded = frame.encode().unwrap();
        let mut reader = FrameReader::default();
        reader.push(&encoded[..5]);
        assert!(reader.next_frame().is_none());
        reader.push(&encoded[5..]);
        let decoded = reader.next_frame().unwrap();
        assert_eq!(decoded.payload, Bytes::from_static(b"abc"));
        assert!(reader.next_frame().is_none());
    }
}
