//! GameStream pairing, implemented against Sunshine's server side.
//!
//! moonlight-common-c deliberately does not pair: the exchange lives in the
//! Moonlight application. Rather than pull in Qt, this crate implements the
//! protocol directly from Sunshine's nvhttp.cpp:
//!
//! 1. salt + PIN are hashed into an AES key,
//! 2. getservercert returns the host certificate and confirms the PIN,
//! 3. clientchallenge / serverchallengeresp exchange and verify secrets,
//! 4. clientpairingsecret completes the pairing on the HTTP port,
//! 5. pairchallenge finalises it on the HTTPS port.
//!
//! After a successful run the host stores our client certificate, which is what
//! moonlight-common-c needs before LiStartConnection will accept the host.

use er_core::error::{EasyRemoteError, ErrorCode, Result};
use rand::RngCore;
use rsa::pkcs8::{DecodePrivateKey, EncodePrivateKey, LineEnding};
use rsa::{RsaPrivateKey, RsaPublicKey};
use sha2::{Digest, Sha256};

pub mod identity;
pub mod protocol;

pub use identity::PairingIdentity;
pub use protocol::{pair, PairingOutcome};

/// Errors specific to pairing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PairingError {
    #[error("the host rejected the PIN")]
    WrongPin,
    #[error("another pairing is already in progress on the host")]
    AlreadyInProgress,
    #[error("the host answered with an unexpected payload: {0}")]
    Protocol(String),
    #[error("signature verification failed (possible MITM)")]
    BadSignature,
    #[error("crypto failure: {0}")]
    Crypto(String),
}

impl From<PairingError> for EasyRemoteError {
    fn from(value: PairingError) -> Self {
        let code = match value {
            PairingError::WrongPin => ErrorCode::PairingCodeInvalid,
            PairingError::AlreadyInProgress => ErrorCode::PairingTooManyAttempts,
            PairingError::BadSignature => ErrorCode::DeviceKeyMismatch,
            _ => ErrorCode::PairingCodeInvalid,
        };
        EasyRemoteError::new(code, value.to_string())
    }
}

/// AES key derived from salt and PIN, exactly as the host derives it.
pub fn derive_aes_key(salt: &[u8], pin: &str) -> [u8; 16] {
    let mut hasher = Sha256::new();
    hasher.update(salt);
    hasher.update(pin.as_bytes());
    let digest = hasher.finalize();
    let mut key = [0u8; 16];
    key.copy_from_slice(&digest[..16]);
    key
}

/// AES-128-ECB encrypt, matching the host's cipher.
pub fn aes_encrypt(key: &[u8; 16], data: &[u8]) -> Vec<u8> {
    use aes::cipher::{BlockEncrypt, KeyInit};
    let cipher = aes::Aes128::new(key.into());
    let mut out = data.to_vec();
    for chunk in out.chunks_mut(16) {
        if chunk.len() == 16 {
            cipher.encrypt_block(chunk.into());
        }
    }
    out
}

/// AES-128-ECB decrypt, matching the host's cipher.
pub fn aes_decrypt(key: &[u8; 16], data: &[u8]) -> Vec<u8> {
    use aes::cipher::{BlockDecrypt, KeyInit};
    let cipher = aes::Aes128::new(key.into());
    let mut out = data.to_vec();
    for chunk in out.chunks_mut(16) {
        if chunk.len() == 16 {
            cipher.decrypt_block(chunk.into());
        }
    }
    out
}

/// The uniqueid a host keys our pairing and sessions by: a stable hash of our
/// certificate, so it survives restarts without extra state.
pub fn unique_id(identity: &PairingIdentity) -> String {
    let mut hasher = Sha256::new();
    hasher.update(identity.cert_pem().as_bytes());
    hex::encode(&hasher.finalize()[..16])
}

pub fn random_bytes(len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    rand::rngs::OsRng.fill_bytes(&mut out);
    out
}

/// Generate an RSA key for the pairing identity.
pub fn generate_key() -> Result<RsaPrivateKey, PairingError> {
    RsaPrivateKey::new(&mut rand::rngs::OsRng, 2048)
        .map_err(|e| PairingError::Crypto(format!("RSA key generation failed: {e}")))
}

pub fn key_to_pem(key: &RsaPrivateKey) -> Result<String, PairingError> {
    key.to_pkcs8_pem(LineEnding::LF)
        .map(|pem| pem.to_string())
        .map_err(|e| PairingError::Crypto(format!("cannot encode key: {e}")))
}

pub fn key_from_pem(pem: &str) -> Result<RsaPrivateKey, PairingError> {
    RsaPrivateKey::from_pkcs8_pem(pem)
        .map_err(|e| PairingError::Crypto(format!("cannot parse key: {e}")))
}

pub fn public_of(key: &RsaPrivateKey) -> RsaPublicKey {
    RsaPublicKey::from(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_aes_key_matches_the_host_derivation() {
        // SHA-256(salt || pin) truncated to 16 bytes; the host does the same.
        let key = derive_aes_key(b"0123456789abcdef", "1234");
        let mut hasher = Sha256::new();
        hasher.update(b"0123456789abcdef");
        hasher.update(b"1234");
        let digest = hasher.finalize();
        assert_eq!(&key[..], &digest[..16]);
        assert_eq!(key.len(), 16);
    }

    #[test]
    fn aes_round_trips() {
        let key = derive_aes_key(b"salt", "9999");
        let plaintext = b"0123456789abcdef";
        let ciphertext = aes_encrypt(&key, plaintext);
        assert_ne!(&ciphertext[..], &plaintext[..]);
        assert_eq!(aes_decrypt(&key, &ciphertext), plaintext.to_vec());
    }

    #[test]
    fn a_different_pin_changes_the_key() {
        let a = derive_aes_key(b"salt", "1111");
        let b = derive_aes_key(b"salt", "2222");
        assert_ne!(a, b);
    }

    #[test]
    fn key_round_trips_through_pem() {
        use rsa::traits::PublicKeyParts;
        let key = generate_key().expect("keygen");
        let pem = key_to_pem(&key).expect("pem");
        let back = key_from_pem(&pem).expect("parse");
        assert_eq!(public_of(&back).n(), public_of(&key).n());
    }
}
