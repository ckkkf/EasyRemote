//! Cryptography for EasyRemote.
//!
//! Design:
//! * long-term identity is Ed25519 (signing) plus X25519 (Noise static key),
//!   both generated locally and never exported;
//! * every peer connection performs a Noise XX handshake with the session ticket
//!   as prologue, which binds the channel to the control plane's authorisation
//!   decision;
//! * channel keys are derived from the handshake hash with HKDF-SHA256;
//! * stream records use ChaCha20-Poly1305 with explicit, strictly increasing
//!   counters; datagrams use a sequence-numbered nonce plus a sliding replay
//!   window;
//! * session tickets are HMAC-SHA256 signed by the control plane and verified in
//!   constant time.
//!
//! No bespoke cryptographic primitive is implemented here: all primitives come
//! from audited crates (dalek, RustCrypto, snow).

pub mod handshake;
pub mod identity;
pub mod pairing;
pub mod record;
pub mod secrets;
pub mod ticket;

pub use identity::{decode_public_key, encode_public_key, fingerprint_of, DeviceIdentity};
pub use record::{
    expand, PacketReceiver, PacketSender, RecordReceiver, RecordSender, ReplayWindow, SessionKeys,
    SymmetricKey,
};

/// Errors raised by the crypto layer. Message text never includes key material.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CryptoError {
    #[error("invalid key material")]
    InvalidKeyMaterial,
    #[error("encryption failed")]
    EncryptFailed,
    #[error("decryption failed")]
    DecryptFailed,
    #[error("record truncated")]
    TruncatedRecord,
    #[error("replayed record or datagram detected")]
    ReplayDetected,
    #[error("record arrived out of order")]
    RecordOutOfOrder,
    #[error("record counter exhausted; channel must be rekeyed")]
    CounterExhausted,
    #[error("invalid public key")]
    BadPublicKey,
    #[error("signature verification failed")]
    BadSignature,
    #[error("handshake failed: {0}")]
    Handshake(String),
    #[error("peer static key does not match the pinned key")]
    PeerKeyMismatch,
    #[error("ticket invalid")]
    TicketInvalid,
    #[error("ticket expired")]
    TicketExpired,
    #[error("pairing code mismatch")]
    PairingMismatch,
    #[error("too many pairing attempts")]
    TooManyAttempts,
    #[error("storage error: {0}")]
    Storage(String),
    #[error("secret not found: {0}")]
    SecretNotFound(String),
}

pub type Result<T, E = CryptoError> = std::result::Result<T, E>;

impl From<CryptoError> for er_core::error::EasyRemoteError {
    fn from(value: CryptoError) -> Self {
        use er_core::error::{EasyRemoteError, ErrorCode};
        let code = match value {
            CryptoError::PeerKeyMismatch => ErrorCode::DeviceKeyMismatch,
            CryptoError::TicketInvalid | CryptoError::TicketExpired => {
                ErrorCode::SessionTicketInvalid
            }
            CryptoError::ReplayDetected | CryptoError::RecordOutOfOrder => {
                ErrorCode::NetPacketAuthFailed
            }
            CryptoError::Handshake(_) => ErrorCode::SessionHandshakeFailed,
            CryptoError::Storage(_) => ErrorCode::InternalStorage,
            CryptoError::SecretNotFound(_) => ErrorCode::ConfigMissing,
            CryptoError::TooManyAttempts => ErrorCode::PairingTooManyAttempts,
            CryptoError::PairingMismatch => ErrorCode::PairingCodeInvalid,
            _ => ErrorCode::NetPacketAuthFailed,
        };
        EasyRemoteError::new(code, value.to_string())
    }
}
