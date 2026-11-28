//! Shared low-level helpers: time, hashing, encoding and randomness.
//!
//! Every helper here is used by production code; tests exercise the same
//! functions instead of re-implementing them.

use er_core::error::{EasyRemoteError, ErrorCode, Result};
use hmac::{Hmac, Mac};
use rand::RngCore;
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

type HmacSha256 = Hmac<Sha256>;

/// Current wall-clock time in Unix milliseconds.
///
/// A clock before the epoch is impossible on supported platforms; clamping to
/// zero keeps the server alive instead of panicking in that edge case.
pub fn now_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(delta) => i64::try_from(delta.as_millis()).unwrap_or(i64::MAX),
        Err(_) => 0,
    }
}

/// Convert seconds to milliseconds without overflowing.
pub fn secs_to_ms(secs: u64) -> i64 {
    i64::try_from(secs.saturating_mul(1000)).unwrap_or(i64::MAX)
}

/// SHA-256 digest rendered as lowercase hex.
pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    hex::encode(digest)
}

/// HMAC-SHA256 over an arbitrary message.
pub fn hmac_sha256(secret: &[u8], message: &[u8]) -> [u8; 32] {
    let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC accepts keys of any length");
    mac.update(message);
    mac.finalize().into_bytes().into()
}

/// Verify an HMAC-SHA256 tag in constant time.
pub fn hmac_verify(secret: &[u8], message: &[u8], tag: &[u8]) -> bool {
    let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC accepts keys of any length");
    mac.update(message);
    mac.verify_slice(tag).is_ok()
}

/// Constant-time byte comparison.
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

/// Cryptographically random bytes from the operating system.
pub fn random_bytes(len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; len];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    buf
}

/// URL-safe base64 without padding.
pub fn b64url_encode(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(data)
}

/// Decode URL-safe base64, rejecting padding and non-canonical input.
pub fn b64url_decode(input: &str) -> std::result::Result<Vec<u8>, base64::DecodeError> {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(input)
}

/// Decode base64 in any of the four common alphabets.
///
/// The control-plane contract only says "Base64" for a device public key.
/// Browsers emit standard base64 from btoa (with '+', '/' and padding); the
/// Rust agents emit URL-safe base64 without padding. Both spellings of the
/// same 32 bytes must be accepted, otherwise the web console can never
/// register a device.
pub fn decode_base64_any(input: &str) -> std::result::Result<Vec<u8>, base64::DecodeError> {
    use base64::Engine;
    let engines = [
        &base64::engine::general_purpose::STANDARD,
        &base64::engine::general_purpose::STANDARD_NO_PAD,
        &base64::engine::general_purpose::URL_SAFE,
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
    ];
    let mut last = None;
    for engine in engines {
        match engine.decode(input) {
            Ok(bytes) => return Ok(bytes),
            Err(err) => last = Some(err),
        }
    }
    Err(last.expect("at least one engine was tried"))
}

/// Decode a device public key upload; exactly 32 raw bytes are expected.
pub fn decode_public_key(input: &str) -> Result<[u8; 32]> {
    let raw = decode_base64_any(input).map_err(|err| {
        EasyRemoteError::new(
            ErrorCode::DeviceKeyMismatch,
            "public_key is not valid base64",
        )
        .with_detail(err.to_string())
    })?;
    let bytes: [u8; 32] = raw.try_into().map_err(|_| {
        EasyRemoteError::new(
            ErrorCode::DeviceKeyMismatch,
            "public_key must decode to 32 bytes",
        )
    })?;
    Ok(bytes)
}

/// Generate an opaque URL-safe token with the supplied prefix.
pub fn random_token(prefix: &str, bytes: usize) -> String {
    format!("{prefix}_{}", b64url_encode(&random_bytes(bytes)))
}

/// Generate a 6 digit numeric pairing code using rejection sampling so every
/// code is uniformly distributed.
pub fn random_pairing_code() -> String {
    let mut rng = rand::rngs::OsRng;
    // 4_000_000_000 is the largest multiple of 1_000_000 below 2^32.
    loop {
        let value = rng.next_u32();
        if value < 4_000_000_000 {
            return format!("{:06}", value % 1_000_000);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_roundtrip_and_tamper() {
        let tag = hmac_sha256(b"secret", b"message");
        assert!(hmac_verify(b"secret", b"message", &tag));
        assert!(!hmac_verify(b"secret", b"message!", &tag));
        assert!(!hmac_verify(b"other", b"message", &tag));
    }

    #[test]
    fn constant_time_eq_compares_content() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
    }

    #[test]
    fn pairing_codes_are_six_digits() {
        for _ in 0..512 {
            let code = random_pairing_code();
            assert_eq!(code.len(), 6);
            assert!(code.chars().all(|c| c.is_ascii_digit()));
        }
    }

    #[test]
    fn public_key_accepts_standard_and_url_safe_base64() {
        use base64::Engine;
        // A key whose encoding contains '+' and '/' plus the mandatory '='
        // padding is the case the browser produces from btoa and the case the
        // server used to reject.
        let mut key = [0u8; 32];
        key[0] = 0xfb;
        key[1] = 0xff;
        key[2] = 0xfe;
        let standard = base64::engine::general_purpose::STANDARD.encode(key);
        assert!(standard.contains('+') && standard.ends_with('='));
        assert_eq!(&decode_public_key(&standard).unwrap()[..], key.as_slice());
        let standard_no_pad = standard.trim_end_matches('=');
        assert_eq!(
            &decode_public_key(standard_no_pad).unwrap()[..],
            key.as_slice()
        );
        let url_safe = base64::engine::general_purpose::URL_SAFE.encode(key);
        assert_eq!(&decode_public_key(&url_safe).unwrap()[..], key.as_slice());
        assert_eq!(
            &decode_public_key(&b64url_encode(&key)).unwrap()[..],
            key.as_slice()
        );
    }

    #[test]
    fn public_key_length_is_enforced() {
        let key = random_bytes(32);
        let encoded = b64url_encode(&key);
        let decoded = decode_public_key(&encoded).unwrap();
        assert_eq!(&decoded[..], key.as_slice());
        assert_eq!(
            decode_public_key(&b64url_encode(&random_bytes(16)))
                .unwrap_err()
                .code,
            ErrorCode::DeviceKeyMismatch
        );
        assert_eq!(
            decode_public_key("***").unwrap_err().code,
            ErrorCode::DeviceKeyMismatch
        );
    }

    #[test]
    fn token_prefix_and_entropy() {
        let token = random_token("erd", 32);
        assert!(token.starts_with("erd_"));
        assert!(token.len() > 32);
        assert_ne!(token, random_token("erd", 32));
    }

    #[test]
    fn timestamps_are_positive() {
        assert!(now_ms() > 0);
        assert_eq!(secs_to_ms(2), 2000);
    }
}
