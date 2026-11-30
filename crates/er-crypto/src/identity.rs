//! Device identity: long-term Ed25519 signing key plus an X25519 static key used
//! by the Noise handshake.
//!
//! Storage rules:
//! * the identity file lives in the data directory and is chmod 0600 on Unix,
//! * the file never leaves the device and is never logged,
//! * a device fingerprint (first 16 hex chars of SHA-256 over the Ed25519 public
//!   key) is the only part shown to users and to the control plane.

use crate::CryptoError;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::Path;
use x25519_dalek::StaticSecret;

/// On-disk identity document (versioned JSON).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct IdentityFile {
    version: u8,
    ed25519_secret: String,
    x25519_secret: String,
    created_at_ms: i64,
}

/// A device key pair bundle.
#[derive(Clone)]
pub struct DeviceIdentity {
    signing: SigningKey,
    verifier: VerifyingKey,
    static_secret: StaticSecret,
    static_public: [u8; 32],
    created_at_ms: i64,
}

impl std::fmt::Debug for DeviceIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceIdentity")
            .field("public_key", &hex::encode(self.public_key()))
            .field("fingerprint", &self.fingerprint())
            .finish()
    }
}

impl DeviceIdentity {
    /// Generate a fresh identity.
    pub fn generate() -> Self {
        let signing = SigningKey::generate(&mut OsRng);
        let static_secret = StaticSecret::random_from_rng(OsRng);
        let static_public = x25519_dalek::PublicKey::from(&static_secret).to_bytes();
        let verifier = signing.verifying_key();
        Self {
            signing,
            verifier,
            static_secret,
            static_public,
            created_at_ms: now_ms(),
        }
    }

    /// Load an identity, creating one when the file does not exist.
    pub fn load_or_create(path: impl AsRef<Path>) -> Result<Self, CryptoError> {
        let path = path.as_ref();
        if path.exists() {
            Self::load(path)
        } else {
            let identity = Self::generate();
            identity.save(path)?;
            Ok(identity)
        }
    }

    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), CryptoError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| CryptoError::Storage(format!("create {}: {e}", parent.display())))?;
        }
        let doc = IdentityFile {
            version: 1,
            ed25519_secret: hex::encode(self.signing.to_bytes()),
            x25519_secret: hex::encode(self.static_secret.to_bytes()),
            created_at_ms: self.created_at_ms,
        };
        let json = serde_json::to_vec_pretty(&doc)
            .map_err(|e| CryptoError::Storage(format!("serialise identity: {e}")))?;
        // Write to a temp file then rename so a crash cannot leave a truncated key.
        let tmp = path.with_extension("tmp");
        {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options
                .open(&tmp)
                .map_err(|e| CryptoError::Storage(format!("open {}: {e}", tmp.display())))?;
            file.write_all(&json)
                .map_err(|e| CryptoError::Storage(format!("write {}: {e}", tmp.display())))?;
            file.sync_all()
                .map_err(|e| CryptoError::Storage(format!("sync {}: {e}", tmp.display())))?;
        }
        std::fs::rename(&tmp, path)
            .map_err(|e| CryptoError::Storage(format!("rename identity: {e}")))?;
        Ok(())
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self, CryptoError> {
        let raw = std::fs::read_to_string(path.as_ref())
            .map_err(|e| CryptoError::Storage(format!("read identity: {e}")))?;
        let doc: IdentityFile = serde_json::from_str(&raw)
            .map_err(|e| CryptoError::Storage(format!("parse identity: {e}")))?;
        if doc.version != 1 {
            return Err(CryptoError::Storage(format!(
                "unsupported identity version {}",
                doc.version
            )));
        }
        let sk_bytes = hex::decode(&doc.ed25519_secret)
            .map_err(|e| CryptoError::Storage(format!("bad ed25519 secret: {e}")))?;
        let sk_array: [u8; 32] = sk_bytes
            .try_into()
            .map_err(|_| CryptoError::Storage("ed25519 secret has wrong length".into()))?;
        let x_bytes = hex::decode(&doc.x25519_secret)
            .map_err(|e| CryptoError::Storage(format!("bad x25519 secret: {e}")))?;
        let x_array: [u8; 32] = x_bytes
            .try_into()
            .map_err(|_| CryptoError::Storage("x25519 secret has wrong length".into()))?;
        let signing = SigningKey::from_bytes(&sk_array);
        let verifier = signing.verifying_key();
        let static_secret = StaticSecret::from(x_array);
        let static_public = x25519_dalek::PublicKey::from(&static_secret).to_bytes();
        Ok(Self {
            signing,
            verifier,
            static_secret,
            static_public,
            created_at_ms: doc.created_at_ms,
        })
    }

    /// Ed25519 public key bytes.
    pub fn public_key(&self) -> [u8; 32] {
        self.verifier.to_bytes()
    }

    /// X25519 static public key, used as the Noise static key.
    pub fn noise_static_public(&self) -> [u8; 32] {
        self.static_public
    }

    /// X25519 static secret bytes, consumed by the Noise handshake. Callers must
    /// not persist or log this value.
    pub fn noise_static_secret(&self) -> [u8; 32] {
        self.static_secret.to_bytes()
    }

    /// 16 hex character fingerprint.
    pub fn fingerprint(&self) -> String {
        fingerprint_of(&self.public_key())
    }

    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.signing.sign(message).to_bytes()
    }

    /// Verify a signature produced by another device.
    pub fn verify(
        public_key: &[u8; 32],
        message: &[u8],
        signature: &[u8; 64],
    ) -> Result<(), CryptoError> {
        let verifier =
            VerifyingKey::from_bytes(public_key).map_err(|_| CryptoError::BadPublicKey)?;
        let sig = Signature::from_bytes(signature);
        verifier
            .verify(message, &sig)
            .map_err(|_| CryptoError::BadSignature)
    }

    pub fn created_at_ms(&self) -> i64 {
        self.created_at_ms
    }
}

/// Fingerprint of any Ed25519 public key.
pub fn fingerprint_of(public_key: &[u8; 32]) -> String {
    let digest = Sha256::digest(public_key);
    hex::encode(&digest[..8])
}

/// Encode a public key for the control plane.
///
/// The wire format is base64url without padding: it survives JSON, URLs and log
/// lines unchanged, and matches what the server validates.
pub fn encode_public_key(public_key: &[u8; 32]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(public_key)
}

/// Decode a public key from the control plane.
///
/// Accepts the canonical base64url form and, for older clients, padded standard
/// base64.
pub fn decode_public_key(value: &str) -> Result<[u8; 32], CryptoError> {
    use base64::Engine;
    let trimmed = value.trim();
    let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let bytes = engine
        .decode(trimmed)
        .or_else(|_| base64::engine::general_purpose::STANDARD.decode(trimmed))
        .map_err(|_| CryptoError::BadPublicKey)?;
    bytes.try_into().map_err(|_| CryptoError::BadPublicKey)
}

/// Milliseconds since the Unix epoch.
///
/// 唯一实现在 [`er_core::time::now_ms`]；保留此转发是为了不打断既有调用点。
pub fn now_ms() -> i64 {
    er_core::time::now_ms()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "er-identity-{tag}-{}-{}",
            std::process::id(),
            er_core::ids::Id128::generate().encode()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("identity.json")
    }

    #[test]
    fn generate_sign_verify() {
        let id = DeviceIdentity::generate();
        let msg = b"session-ticket";
        let sig = id.sign(msg);
        DeviceIdentity::verify(&id.public_key(), msg, &sig).unwrap();
        assert!(DeviceIdentity::verify(&id.public_key(), b"other", &sig).is_err());
    }

    #[test]
    fn tampered_signature_is_rejected() {
        let id = DeviceIdentity::generate();
        let mut sig = id.sign(b"x");
        sig[0] ^= 0xff;
        assert!(DeviceIdentity::verify(&id.public_key(), b"x", &sig).is_err());
    }

    #[test]
    fn save_load_roundtrip_and_permissions() {
        let path = temp_path("roundtrip");
        let id = DeviceIdentity::generate();
        id.save(&path).unwrap();
        let loaded = DeviceIdentity::load(&path).unwrap();
        assert_eq!(loaded.public_key(), id.public_key());
        assert_eq!(loaded.noise_static_public(), id.noise_static_public());
        let sig = loaded.sign(b"abc");
        DeviceIdentity::verify(&id.public_key(), b"abc", &sig).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "identity file must be private");
        }
    }

    #[test]
    fn load_or_create_is_idempotent() {
        let path = temp_path("idempotent");
        let a = DeviceIdentity::load_or_create(&path).unwrap();
        let b = DeviceIdentity::load_or_create(&path).unwrap();
        assert_eq!(a.public_key(), b.public_key());
    }

    #[test]
    fn corrupt_file_is_reported() {
        let path = temp_path("corrupt");
        std::fs::write(&path, b"{not json").unwrap();
        let err = DeviceIdentity::load(&path).unwrap_err();
        assert!(matches!(err, CryptoError::Storage(_)));
    }

    #[test]
    fn fingerprint_is_stable_and_short() {
        let id = DeviceIdentity::generate();
        let fp = id.fingerprint();
        assert_eq!(fp.len(), 16);
        assert_eq!(fp, fingerprint_of(&id.public_key()));
    }

    #[test]
    fn public_key_encoding_roundtrip() {
        let id = DeviceIdentity::generate();
        let encoded = encode_public_key(&id.public_key());
        assert_eq!(encoded.len(), 43, "32 bytes in base64url without padding");
        assert!(!encoded.contains('='));
        assert_eq!(decode_public_key(&encoded).unwrap(), id.public_key());
        // Padded standard base64 from an older build must still decode.
        use base64::Engine;
        let padded = base64::engine::general_purpose::STANDARD.encode(id.public_key());
        assert_eq!(decode_public_key(&padded).unwrap(), id.public_key());
        assert!(decode_public_key("!!").is_err());
        assert!(decode_public_key("AAAA").is_err());
    }
}
