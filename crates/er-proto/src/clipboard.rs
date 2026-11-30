//! Clipboard payload model.
//!
//! V1.0 scope: plain UTF-8 text, both directions, with loop suppression driven by
//! a content digest plus an origin device id. Rich formats (HTML, RTF, images,
//! file lists) are deliberately absent from the wire format until a platform
//! backend exists for them.

use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::DeviceId;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Maximum accepted text payload (bytes of UTF-8).
pub const MAX_TEXT_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "format", rename_all = "snake_case")]
pub enum ClipboardContent {
    Text { text: String },
}

impl ClipboardContent {
    pub fn kind(&self) -> &'static str {
        match self {
            ClipboardContent::Text { .. } => "text",
        }
    }

    pub fn size_bytes(&self) -> usize {
        match self {
            ClipboardContent::Text { text } => text.len(),
        }
    }

    /// SHA-256 of the normalised content. Line endings are normalised to LF so a
    /// CRLF platform and an LF platform agree on what "the same content" means.
    pub fn digest(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(self.kind().as_bytes());
        match self {
            ClipboardContent::Text { text } => {
                let normalised = text.replace("\r\n", "\n").replace('\r', "\n");
                hasher.update(normalised.as_bytes());
            }
        }
        hasher.finalize().into()
    }

    pub fn validate(&self) -> Result<()> {
        match self {
            ClipboardContent::Text { text } => {
                if text.len() > MAX_TEXT_BYTES {
                    return Err(EasyRemoteError::new(
                        ErrorCode::ClipboardPayloadTooLarge,
                        format!("clipboard text exceeds {MAX_TEXT_BYTES} bytes"),
                    ));
                }
                if text.contains('\u{0}') {
                    return Err(EasyRemoteError::new(
                        ErrorCode::ClipboardUnsupportedFormat,
                        "clipboard text contains NUL",
                    ));
                }
            }
        }
        Ok(())
    }
}

/// One clipboard change travelling on the peer control channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardUpdate {
    /// Monotonic per-sender sequence number.
    pub seq: u64,
    /// Device that produced the change; used for loop suppression.
    pub origin: DeviceId,
    pub content: ClipboardContent,
    /// Hex SHA-256 of the content, redundant but lets the receiver reject
    /// without re-hashing in the hot path.
    pub digest_hex: String,
}

impl ClipboardUpdate {
    pub fn new(seq: u64, origin: DeviceId, content: ClipboardContent) -> Result<Self> {
        content.validate()?;
        let digest_hex = hex::encode(content.digest());
        Ok(Self {
            seq,
            origin,
            content,
            digest_hex,
        })
    }

    /// Verify the self-describing digest matches the payload.
    pub fn verify(&self) -> Result<()> {
        self.content.validate()?;
        let digest_hex = hex::encode(self.content.digest());
        if digest_hex != self.digest_hex {
            return Err(EasyRemoteError::new(
                ErrorCode::ClipboardUnsupportedFormat,
                "clipboard digest mismatch",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_is_line_ending_agnostic() {
        let a = ClipboardContent::Text {
            text: "line1\r\nline2".into(),
        };
        let b = ClipboardContent::Text {
            text: "line1\nline2".into(),
        };
        assert_eq!(a.digest(), b.digest());
    }

    #[test]
    fn digest_changes_with_content() {
        let a = ClipboardContent::Text { text: "abc".into() };
        let b = ClipboardContent::Text { text: "abd".into() };
        assert_ne!(a.digest(), b.digest());
    }

    #[test]
    fn oversize_is_rejected() {
        let big = ClipboardContent::Text {
            text: "x".repeat(MAX_TEXT_BYTES + 1),
        };
        let err = big.validate().unwrap_err();
        assert_eq!(err.code, ErrorCode::ClipboardPayloadTooLarge);
    }

    #[test]
    fn nul_is_rejected() {
        let bad = ClipboardContent::Text {
            text: "a\u{0}b".into(),
        };
        assert!(bad.validate().is_err());
    }

    #[test]
    fn update_roundtrip_and_verify() {
        let origin = DeviceId::generate();
        let update = ClipboardUpdate::new(
            7,
            origin,
            ClipboardContent::Text {
                text: "hello".into(),
            },
        )
        .unwrap();
        update.verify().unwrap();
        let json = serde_json::to_string(&update).unwrap();
        let back: ClipboardUpdate = serde_json::from_str(&json).unwrap();
        assert_eq!(back, update);

        let mut tampered = update.clone();
        tampered.content = ClipboardContent::Text {
            text: "tampered".into(),
        };
        assert!(tampered.verify().is_err());
    }
}
