//! Length-prefixed frame container used by the peer control channel and the
//! file transfer stream.
//!
//! Layout (big endian):
//!
//! | offset | size | field                                     |
//! |--------|------|-------------------------------------------|
//! | 0      | 2    | magic 0x45 0x52 ("ER")                    |
//! | 2      | 1    | container version (1)                     |
//! | 3      | 1    | kind (see FrameKind)                      |
//! | 4      | 4    | payload length, must be <= MAX_FRAME_LEN  |
//! | 8      | n    | payload                                   |
//!
//! The container is intentionally boring: encryption happens outside of it, so
//! this layer must not assume confidentiality. Length validation happens before
//! allocation to prevent memory amplification attacks from a hostile peer.

use bytes::{Buf, BufMut, Bytes, BytesMut};
use er_core::error::{EasyRemoteError, ErrorCode, Result};

/// Magic bytes "ER".
pub const MAGIC: [u8; 2] = [0x45, 0x52];
/// Current container version.
pub const FRAME_VERSION: u8 = 1;
/// Hard ceiling for a single frame payload (8 MiB).
pub const MAX_FRAME_LEN: usize = 8 * 1024 * 1024;
/// Fixed header size.
pub const HEADER_LEN: usize = 8;

/// Logical channel inside a peer connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FrameKind {
    /// JSON peer control message (see module peer).
    Control = 1,
    /// JSON + binary file transfer message (see module file).
    File = 2,
    /// Cursor shape / position updates (binary).
    Cursor = 3,
    /// Video stream fallback for transports without UDP (browser clients).
    Video = 4,
    /// Audio stream fallback.
    Audio = 5,
    /// Opaque keepalive payload.
    Ping = 6,
    /// WebSocket signalling multiplexing (see module control).
    Signal = 7,
    /// Reserved for future negotiated extensions.
    Extension = 127,
}

impl FrameKind {
    pub fn from_u8(value: u8) -> Result<Self> {
        Ok(match value {
            1 => FrameKind::Control,
            2 => FrameKind::File,
            3 => FrameKind::Cursor,
            4 => FrameKind::Video,
            5 => FrameKind::Audio,
            6 => FrameKind::Ping,
            7 => FrameKind::Signal,
            127 => FrameKind::Extension,
            other => {
                return Err(EasyRemoteError::new(
                    ErrorCode::SessionVersionMismatch,
                    format!("unknown frame kind {other}"),
                ))
            }
        })
    }
}

/// A decoded frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: FrameKind,
    pub payload: Bytes,
}

impl Frame {
    pub fn new(kind: FrameKind, payload: impl Into<Bytes>) -> Self {
        Self {
            kind,
            payload: payload.into(),
        }
    }

    /// Serialise into a fresh buffer.
    pub fn encode(&self) -> Result<Bytes> {
        if self.payload.len() > MAX_FRAME_LEN {
            return Err(EasyRemoteError::new(
                ErrorCode::NetMtuExceeded,
                "frame payload exceeds MAX_FRAME_LEN",
            ));
        }
        let mut buf = BytesMut::with_capacity(HEADER_LEN + self.payload.len());
        buf.put_slice(&MAGIC);
        buf.put_u8(FRAME_VERSION);
        buf.put_u8(self.kind as u8);
        buf.put_u32(self.payload.len() as u32);
        buf.put_slice(&self.payload);
        Ok(buf.freeze())
    }

    /// Parse a complete frame from a buffer.
    pub fn decode(mut buf: Bytes) -> Result<Self> {
        if buf.len() < HEADER_LEN {
            return Err(EasyRemoteError::new(
                ErrorCode::InternalError,
                "frame truncated",
            ));
        }
        if buf[0..2] != MAGIC {
            return Err(EasyRemoteError::new(
                ErrorCode::InternalError,
                "bad frame magic",
            ));
        }
        if buf[2] != FRAME_VERSION {
            return Err(EasyRemoteError::new(
                ErrorCode::SessionVersionMismatch,
                format!("unsupported frame version {}", buf[2]),
            ));
        }
        let kind = FrameKind::from_u8(buf[3])?;
        buf.advance(4);
        let len = buf.get_u32() as usize;
        if len > MAX_FRAME_LEN {
            return Err(EasyRemoteError::new(
                ErrorCode::NetMtuExceeded,
                "frame too large",
            ));
        }
        if buf.len() < len {
            return Err(EasyRemoteError::new(
                ErrorCode::InternalError,
                "frame payload truncated",
            ));
        }
        let payload = buf.split_to(len);
        Ok(Self { kind, payload })
    }

    /// Parse just the header; returns (kind, payload_len) for zero-copy readers.
    pub fn peek_header(header: &[u8]) -> Result<(FrameKind, usize)> {
        if header.len() < HEADER_LEN {
            return Err(EasyRemoteError::new(
                ErrorCode::InternalError,
                "header truncated",
            ));
        }
        if header[0..2] != MAGIC {
            return Err(EasyRemoteError::new(
                ErrorCode::InternalError,
                "bad frame magic",
            ));
        }
        if header[2] != FRAME_VERSION {
            return Err(EasyRemoteError::new(
                ErrorCode::SessionVersionMismatch,
                format!("unsupported frame version {}", header[2]),
            ));
        }
        let kind = FrameKind::from_u8(header[3])?;
        let len = u32::from_be_bytes([header[4], header[5], header[6], header[7]]) as usize;
        if len > MAX_FRAME_LEN {
            return Err(EasyRemoteError::new(
                ErrorCode::NetMtuExceeded,
                "frame too large",
            ));
        }
        Ok((kind, len))
    }
}

impl Frame {
    /// Encode a JSON control payload.
    pub fn json<T: serde::Serialize>(kind: FrameKind, value: &T) -> Result<Bytes> {
        let payload = serde_json::to_vec(value)?;
        Self::new(kind, payload).encode()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::BufMut;

    #[test]
    fn roundtrip() {
        let frame = Frame::new(FrameKind::Control, b"{\"a\":1}".to_vec());
        let bytes = frame.encode().unwrap();
        assert_eq!(bytes.len(), HEADER_LEN + 7);
        let decoded = Frame::decode(bytes).unwrap();
        assert_eq!(decoded, frame);
    }

    #[test]
    fn rejects_bad_magic() {
        let mut bytes = Frame::new(FrameKind::Control, vec![1, 2, 3])
            .encode()
            .unwrap()
            .to_vec();
        bytes[0] = 0;
        assert!(Frame::decode(Bytes::from(bytes)).is_err());
    }

    #[test]
    fn rejects_version_mismatch() {
        let mut bytes = Frame::new(FrameKind::Control, vec![])
            .encode()
            .unwrap()
            .to_vec();
        bytes[2] = 99;
        let err = Frame::decode(Bytes::from(bytes)).unwrap_err();
        assert_eq!(err.code, ErrorCode::SessionVersionMismatch);
    }

    #[test]
    fn rejects_oversized_length_before_allocating() {
        let mut buf = BytesMut::new();
        buf.put_slice(&MAGIC);
        buf.put_u8(FRAME_VERSION);
        buf.put_u8(FrameKind::Video as u8);
        buf.put_u32(MAX_FRAME_LEN as u32 + 1);
        let err = Frame::decode(buf.freeze()).unwrap_err();
        assert_eq!(err.code, ErrorCode::NetMtuExceeded);
    }

    #[test]
    fn rejects_truncated_payload() {
        let mut bytes = Frame::new(FrameKind::File, vec![9; 10])
            .encode()
            .unwrap()
            .to_vec();
        bytes.truncate(bytes.len() - 1);
        assert!(Frame::decode(Bytes::from(bytes)).is_err());
    }

    #[test]
    fn peek_header_matches_decode() {
        let frame = Frame::new(FrameKind::Video, vec![7; 64]);
        let bytes = frame.encode().unwrap();
        let (kind, len) = Frame::peek_header(&bytes[..HEADER_LEN]).unwrap();
        assert_eq!(kind, FrameKind::Video);
        assert_eq!(len, 64);
    }

    #[test]
    fn json_helper_roundtrip() {
        #[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug)]
        struct P {
            a: u8,
        }
        let bytes = Frame::json(FrameKind::Control, &P { a: 3 }).unwrap();
        let frame = Frame::decode(bytes).unwrap();
        let back: P = serde_json::from_slice(&frame.payload).unwrap();
        assert_eq!(back, P { a: 3 });
    }
}
