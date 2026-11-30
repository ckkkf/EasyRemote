//! WebSocket media fallback.
//!
//! A browser cannot open a UDP socket and EasyRemote V1 has no WebRTC stack, so
//! a browser controller receives video over the same WebSocket that carries the
//! session's control messages. The container is the normal
//! crate::framing::Frame with kind Video; the payload starts with a fixed
//! header so an in-band buffer can never be mistaken for a UDP media fragment
//! (crate::media::MediaHeader lives inside the datagram, not the frame).
//!
//! Payload layout (big endian):
//!
//! | offset | size | field                                  |
//! |--------|------|----------------------------------------|
//! | 0      | 2    | magic 0x45 0x52 ("ER")                 |
//! | 2      | 1    | header version (1)                     |
//! | 3      | 1    | flags, bit 0 = keyframe                |
//! | 4      | 1    | codec (see WsVideoCodec)               |
//! | 5      | 3    | reserved, must be zero                 |
//! | 8      | 4    | frame id (per session, monotonic)      |
//! | 12     | 8    | capture timestamp in microseconds      |
//! | 20     | n    | encoded access unit (Annex B)          |
//!
//! The timestamp is relative to the start of the media stream (monotonic), not
//! wall clock: the browser only needs ordering and spacing, and a wall clock
//! would leak the host timezone into the viewer.
//!
//! Control messages of a fallback session reuse crate::peer::PeerMessage and
//! travel as FrameKind::Control; only the session bridge handshake lives here.

use crate::framing::{Frame, FrameKind};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::{DeviceId, SessionId};
use serde::{Deserialize, Serialize};

/// Magic bytes "ER", identical to the datagram and frame containers.
pub const MAGIC: [u8; 2] = [0x45, 0x52];
/// Version of the WebSocket media header.
pub const HEADER_VERSION: u8 = 1;
/// Fixed header size.
pub const HEADER_LEN: usize = 20;
/// Flag bit set when the access unit is a keyframe (IDR).
pub const FLAG_KEYFRAME: u8 = 0x01;

/// Codec of the carried access unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum WsVideoCodec {
    /// H.264 in Annex B byte-stream form (what WebCodecs needs with
    /// `avc: { format: "annexb" }`).
    AvcAnnexB = 1,
    /// H.265 in Annex B byte-stream form.
    HevcAnnexB = 2,
}

impl WsVideoCodec {
    pub fn from_u8(value: u8) -> Result<Self> {
        Ok(match value {
            1 => WsVideoCodec::AvcAnnexB,
            2 => WsVideoCodec::HevcAnnexB,
            other => {
                return Err(EasyRemoteError::new(
                    ErrorCode::SessionVersionMismatch,
                    format!("unknown ws media codec {other}"),
                ))
            }
        })
    }

    /// WebCodecs `avc.format` value the browser must configure.
    pub fn webcodecs_format(self) -> &'static str {
        match self {
            WsVideoCodec::AvcAnnexB => "annexb",
            WsVideoCodec::HevcAnnexB => "annexb",
        }
    }
}

/// Header in front of one access unit on the fallback channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WsVideoHeader {
    pub frame_id: u32,
    pub keyframe: bool,
    pub timestamp_us: u64,
    pub codec: WsVideoCodec,
}

impl WsVideoHeader {
    pub fn new(frame_id: u32, keyframe: bool, timestamp_us: u64, codec: WsVideoCodec) -> Self {
        Self {
            frame_id,
            keyframe,
            timestamp_us,
            codec,
        }
    }

    /// Serialise this header followed by one access unit.
    pub fn encode(&self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER_LEN + data.len());
        out.extend_from_slice(&MAGIC);
        out.push(HEADER_VERSION);
        out.push(if self.keyframe { FLAG_KEYFRAME } else { 0 });
        out.push(self.codec as u8);
        out.extend_from_slice(&[0, 0, 0]);
        out.extend_from_slice(&self.frame_id.to_be_bytes());
        out.extend_from_slice(&self.timestamp_us.to_be_bytes());
        out.extend_from_slice(data);
        out
    }

    /// Parse a fallback payload into the header and the access unit.
    pub fn decode(payload: &[u8]) -> Result<(Self, &[u8])> {
        if payload.len() < HEADER_LEN {
            return Err(EasyRemoteError::new(
                ErrorCode::SessionVersionMismatch,
                "ws media payload is shorter than its header",
            ));
        }
        if payload[0..2] != MAGIC {
            return Err(EasyRemoteError::new(
                ErrorCode::SessionVersionMismatch,
                "ws media payload has a bad magic",
            ));
        }
        if payload[2] != HEADER_VERSION {
            return Err(EasyRemoteError::new(
                ErrorCode::SessionVersionMismatch,
                format!("unsupported ws media header version {}", payload[2]),
            ));
        }
        let flags = payload[3];
        let codec = WsVideoCodec::from_u8(payload[4])?;
        let frame_id = u32::from_be_bytes([payload[8], payload[9], payload[10], payload[11]]);
        let timestamp_us = u64::from_be_bytes([
            payload[12],
            payload[13],
            payload[14],
            payload[15],
            payload[16],
            payload[17],
            payload[18],
            payload[19],
        ]);
        Ok((
            Self {
                frame_id,
                keyframe: flags & FLAG_KEYFRAME != 0,
                timestamp_us,
                codec,
            },
            &payload[HEADER_LEN..],
        ))
    }

    /// Wrap one access unit into a complete framing::Frame of kind Video.
    pub fn into_frame(self, data: &[u8]) -> Frame {
        Frame::new(FrameKind::Video, self.encode(data))
    }
}

/// Which side of a fallback session a socket belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaRole {
    Host,
    Controller,
}

/// First message on the media bridge; both sides send one.
///
/// The browser cannot attach an Authorization header to a WebSocket upgrade, so
/// the device token travels here exactly like it does on the signalling socket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MediaBridgeMessage {
    Join {
        device_id: DeviceId,
        device_token: String,
        session_id: SessionId,
        role: MediaRole,
        protocol_version: u16,
    },
    /// The bridge accepted the socket and reports whether the other side is in.
    Joined {
        session_id: SessionId,
        role: MediaRole,
        peer_present: bool,
    },
    /// Bridge-side or peer-side problem.
    Error {
        code: ErrorCode,
        message: String,
        fatal: bool,
    },
    Bye {
        reason: String,
    },
}

impl MediaBridgeMessage {
    pub fn encode(&self) -> Result<Vec<u8>> {
        let payload = serde_json::to_vec(self)?;
        let frame = Frame::new(FrameKind::Signal, payload);
        Ok(frame.encode()?.to_vec())
    }

    pub fn decode(payload: &[u8]) -> Result<Self> {
        let frame = Frame::decode(bytes::Bytes::copy_from_slice(payload))?;
        if frame.kind != FrameKind::Signal {
            return Err(EasyRemoteError::new(
                ErrorCode::SessionVersionMismatch,
                "expected a Signal frame on the media bridge",
            ));
        }
        serde_json::from_slice(&frame.payload).map_err(|err| {
            EasyRemoteError::new(
                ErrorCode::SessionVersionMismatch,
                "malformed media bridge message",
            )
            .with_detail(err.to_string())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_roundtrip_keeps_every_field() {
        let header = WsVideoHeader::new(7, true, 1_234_567, WsVideoCodec::AvcAnnexB);
        let payload = header.encode(&[0x00, 0x00, 0x00, 0x01, 0x67]);
        assert_eq!(payload.len(), HEADER_LEN + 5);
        let (parsed, data) = WsVideoHeader::decode(&payload).expect("decode");
        assert_eq!(parsed, header);
        assert_eq!(data, &[0x00, 0x00, 0x00, 0x01, 0x67]);
    }

    #[test]
    fn keyframe_flag_and_codec_survive_serialisation() {
        let frame = WsVideoHeader::new(1, false, 0, WsVideoCodec::HevcAnnexB);
        let bytes = frame.encode(b"x");
        assert_eq!(
            bytes[3] & FLAG_KEYFRAME,
            0,
            "a delta frame must not set the flag"
        );
        let (parsed, _) = WsVideoHeader::decode(&bytes).expect("decode");
        assert!(!parsed.keyframe);
        assert_eq!(parsed.codec, WsVideoCodec::HevcAnnexB);
    }

    #[test]
    fn rejects_truncated_payload() {
        let bytes = WsVideoHeader::new(1, true, 0, WsVideoCodec::AvcAnnexB).encode(b"");
        let err = WsVideoHeader::decode(&bytes[..HEADER_LEN - 1]).expect_err("truncated");
        assert_eq!(err.code, ErrorCode::SessionVersionMismatch);
    }

    #[test]
    fn rejects_bad_magic_and_version() {
        let mut bytes = WsVideoHeader::new(1, true, 0, WsVideoCodec::AvcAnnexB).encode(b"");
        bytes[0] = 0;
        assert!(WsVideoHeader::decode(&bytes).is_err());

        let mut bytes = WsVideoHeader::new(1, true, 0, WsVideoCodec::AvcAnnexB).encode(b"");
        bytes[2] = 9;
        let err = WsVideoHeader::decode(&bytes).expect_err("version");
        assert_eq!(err.code, ErrorCode::SessionVersionMismatch);

        let mut bytes = WsVideoHeader::new(1, true, 0, WsVideoCodec::AvcAnnexB).encode(b"");
        bytes[4] = 42;
        assert!(
            WsVideoHeader::decode(&bytes).is_err(),
            "unknown codec must not parse"
        );
    }

    #[test]
    fn video_frame_uses_the_video_kind() {
        let frame = WsVideoHeader::new(3, true, 10, WsVideoCodec::AvcAnnexB).into_frame(b"abc");
        assert_eq!(frame.kind, FrameKind::Video);
        let decoded = Frame::decode(frame.encode().expect("encode")).expect("frame decode");
        let (header, data) = WsVideoHeader::decode(&decoded.payload).expect("header");
        assert_eq!(header.frame_id, 3);
        assert_eq!(data, b"abc");
    }

    #[test]
    fn bridge_messages_roundtrip() {
        let join = MediaBridgeMessage::Join {
            device_id: DeviceId::generate(),
            device_token: "tok".into(),
            session_id: SessionId::generate(),
            role: MediaRole::Controller,
            protocol_version: 1,
        };
        let bytes = join.encode().expect("encode");
        assert_eq!(MediaBridgeMessage::decode(&bytes).expect("decode"), join);

        let joined = MediaBridgeMessage::Joined {
            session_id: SessionId::generate(),
            role: MediaRole::Host,
            peer_present: false,
        };
        let bytes = joined.encode().expect("encode");
        assert_eq!(MediaBridgeMessage::decode(&bytes).expect("decode"), joined);
    }

    #[test]
    fn non_signal_frame_is_rejected() {
        let frame = Frame::new(FrameKind::Video, b"{}".to_vec());
        let bytes = frame.encode().expect("encode");
        let err = MediaBridgeMessage::decode(&bytes).expect_err("kind");
        assert_eq!(err.code, ErrorCode::SessionVersionMismatch);
    }
}
