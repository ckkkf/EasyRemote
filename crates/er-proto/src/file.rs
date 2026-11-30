//! File transfer wire format.
//!
//! File transfer runs on its own frame kind so that a large transfer never
//! delays input or clipboard traffic (head-of-line blocking is per channel, not
//! per connection). The control messages are JSON; bulk data uses a fixed binary
//! chunk header:
//!
//! | offset | size | field                          |
//! |--------|------|--------------------------------|
//! | 0      | 16   | transfer id (raw bytes)        |
//! | 16     | 8    | chunk offset (big endian)      |
//! | 24     | 4    | payload length (big endian)    |
//! | 28     | 1    | flags (bit0 = final chunk)     |
//! | 29     | n    | payload                        |

use bytes::{Buf, BufMut, Bytes, BytesMut};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::TransferId;
use serde::{Deserialize, Serialize};

pub const CHUNK_HEADER_LEN: usize = 29;
/// Upper bound for one chunk payload (1 MiB); the negotiated chunk size is
/// usually far smaller and is validated by the receiver.
pub const MAX_CHUNK_LEN: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictPolicy {
    /// Append " (1)", " (2)", ... before the extension.
    Rename,
    /// Replace the destination atomically.
    Overwrite,
    /// Leave the existing file untouched and complete immediately.
    Skip,
    /// Ask the receiving user; the transfer stays pending.
    Ask,
}

impl ConflictPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            ConflictPolicy::Rename => "rename",
            ConflictPolicy::Overwrite => "overwrite",
            ConflictPolicy::Skip => "skip",
            ConflictPolicy::Ask => "ask",
        }
    }
}

/// Sender -> receiver offer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOffer {
    pub transfer_id: TransferId,
    /// File name only; never a path, so the receiver cannot be tricked into
    /// writing outside its receive directory.
    pub name: String,
    /// Optional sub-directory relative to the receive root, already sanitised by
    /// the sender; the receiver re-sanitises and rejects traversal.
    pub relative_dir: Option<String>,
    pub size: u64,
    /// Modification time in milliseconds since the Unix epoch (0 = unknown).
    pub mtime_ms: i64,
    /// Lowercase hex SHA-256 over the whole file.
    pub sha256: String,
    pub chunk_size: u32,
    /// Offset the receiver already has (resume hint, 0 for a fresh transfer).
    pub resume_from: u64,
    pub conflict_policy: ConflictPolicy,
}

/// Receiver -> sender acceptance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileAccept {
    pub transfer_id: TransferId,
    /// Byte offset the sender must start from.
    pub start_offset: u64,
    /// Effective chunk size requested by the receiver.
    pub chunk_size: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FileMessage {
    Offer(FileOffer),
    Accept(FileAccept),
    Reject {
        transfer_id: TransferId,
        code: u16,
        message: String,
    },
    /// Receiver reports durable progress (survives restart).
    Progress {
        transfer_id: TransferId,
        received: u64,
    },
    /// Sender finished writing all bytes.
    Complete {
        transfer_id: TransferId,
        sha256: String,
    },
    /// Receiver verified the hash.
    Verified {
        transfer_id: TransferId,
        path: String,
        bytes: u64,
    },
    Cancel {
        transfer_id: TransferId,
        reason: String,
    },
    /// Either side asks for a missing range (retransmit).
    Retransmit {
        transfer_id: TransferId,
        offset: u64,
        len: u32,
    },
    Error {
        transfer_id: TransferId,
        code: u16,
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkHeader {
    pub transfer_id: TransferId,
    pub offset: u64,
    pub len: u32,
    pub last: bool,
}

impl ChunkHeader {
    pub fn encode(&self, payload: &[u8]) -> Result<Bytes> {
        if payload.len() > MAX_CHUNK_LEN {
            return Err(EasyRemoteError::new(
                ErrorCode::FileTooLarge,
                "chunk exceeds limit",
            ));
        }
        let mut buf = BytesMut::with_capacity(CHUNK_HEADER_LEN + payload.len());
        buf.put_slice(self.transfer_id.as_bytes());
        buf.put_u64(self.offset);
        buf.put_u32(payload.len() as u32);
        buf.put_u8(u8::from(self.last));
        buf.put_slice(payload);
        Ok(buf.freeze())
    }

    pub fn decode(mut buf: Bytes) -> Result<(Self, Bytes)> {
        if buf.len() < CHUNK_HEADER_LEN {
            return Err(EasyRemoteError::new(
                ErrorCode::FileChunkOutOfOrder,
                "chunk header truncated",
            ));
        }
        let mut id = [0u8; 16];
        id.copy_from_slice(&buf[..16]);
        buf.advance(16);
        let offset = buf.get_u64();
        let len = buf.get_u32() as usize;
        let flags = buf.get_u8();
        if len > MAX_CHUNK_LEN || buf.len() < len {
            return Err(EasyRemoteError::new(
                ErrorCode::FileChunkOutOfOrder,
                "chunk payload invalid",
            ));
        }
        let payload = buf.split_to(len);
        Ok((
            Self {
                transfer_id: TransferId::from_bytes(id),
                offset,
                len: len as u32,
                last: flags & 1 == 1,
            },
            payload,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_offer() -> FileOffer {
        FileOffer {
            transfer_id: TransferId::generate(),
            name: "report.pdf".into(),
            relative_dir: Some("2026/11".into()),
            size: 8 * 1024 * 1024,
            mtime_ms: 1_700_000_000_000,
            sha256: "a".repeat(64),
            chunk_size: 256 * 1024,
            resume_from: 1024,
            conflict_policy: ConflictPolicy::Rename,
        }
    }

    #[test]
    fn message_roundtrip() {
        let msg = FileMessage::Offer(sample_offer());
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("\"kind\":\"offer\""));
        let back: FileMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn chunk_roundtrip() {
        let header = ChunkHeader {
            transfer_id: TransferId::generate(),
            offset: 4096,
            len: 0,
            last: true,
        };
        let payload = vec![9u8; 1234];
        let bytes = header.encode(&payload).unwrap();
        let (decoded, body) = ChunkHeader::decode(bytes).unwrap();
        assert_eq!(decoded.transfer_id, header.transfer_id);
        assert_eq!(decoded.offset, 4096);
        assert_eq!(decoded.len, 1234);
        assert!(decoded.last);
        assert_eq!(body.as_ref(), payload.as_slice());
    }

    #[test]
    fn chunk_rejects_truncated_payload() {
        let header = ChunkHeader {
            transfer_id: TransferId::generate(),
            offset: 0,
            len: 0,
            last: false,
        };
        let mut bytes = header.encode(&[1u8; 100]).unwrap().to_vec();
        bytes.truncate(50);
        assert!(ChunkHeader::decode(Bytes::from(bytes)).is_err());
    }

    #[test]
    fn chunk_rejects_wrong_length_field() {
        let header = ChunkHeader {
            transfer_id: TransferId::generate(),
            offset: 0,
            len: 0,
            last: false,
        };
        let mut bytes = header.encode(&[1u8; 10]).unwrap().to_vec();
        // Claim 5000 bytes but only send 10.
        bytes[24..28].copy_from_slice(&5000u32.to_be_bytes());
        assert!(ChunkHeader::decode(Bytes::from(bytes)).is_err());
    }
}
