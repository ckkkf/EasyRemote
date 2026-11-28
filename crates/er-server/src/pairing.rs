//! Pairing codes: six random digits, hashed at rest, five minute TTL and a
//! bounded number of confirmation attempts.

use crate::util::{constant_time_eq, hmac_sha256, random_pairing_code, secs_to_ms};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::PairingId;

/// Default pairing code lifetime in seconds.
pub const DEFAULT_PAIRING_TTL_SECS: u64 = 300;
/// Confirmation attempts allowed per pairing.
pub const MAX_PAIRING_ATTEMPTS: u32 = 5;

/// Generate a fresh six digit code.
pub fn generate_code() -> String {
    random_pairing_code()
}

/// A code is exactly six ASCII digits.
pub fn is_valid_code(code: &str) -> bool {
    code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())
}

/// HMAC digest stored in the pairings table.
pub fn code_hash(secret: &[u8], pairing_id: PairingId, code: &str) -> String {
    let message = format!("pair|{pairing_id}|{code}");
    hex::encode(hmac_sha256(secret, message.as_bytes()))
}

/// Constant-time code check.
pub fn verify_code(secret: &[u8], pairing_id: PairingId, code: &str, stored_hash: &str) -> bool {
    let candidate = code_hash(secret, pairing_id, code);
    constant_time_eq(candidate.as_bytes(), stored_hash.as_bytes())
}

/// Expiry check based on the real clock.
pub fn is_expired(expires_at: i64, now_ms: i64) -> bool {
    expires_at <= now_ms
}

/// Pairing lifetime in milliseconds.
pub fn ttl_ms(ttl_secs: u64) -> i64 {
    secs_to_ms(ttl_secs)
}

/// Validate the attempted code and attempt budget before a lookup.
pub fn check_attempt(code: &str, attempts: u32) -> Result<()> {
    if attempts >= MAX_PAIRING_ATTEMPTS {
        return Err(EasyRemoteError::new(
            ErrorCode::PairingTooManyAttempts,
            "too many pairing attempts; request a new code",
        ));
    }
    if !is_valid_code(code) {
        return Err(EasyRemoteError::new(
            ErrorCode::PairingCodeInvalid,
            "pairing code must be six digits",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"pairing-unit-secret-0123456789";

    #[test]
    fn generated_codes_are_valid() {
        for _ in 0..256 {
            assert!(is_valid_code(&generate_code()));
        }
        assert!(!is_valid_code("12345"));
        assert!(!is_valid_code("12345a"));
        assert!(!is_valid_code(" 123456"));
    }

    #[test]
    fn hash_binds_pairing_id_and_secret() {
        let id = PairingId::generate();
        let code = "123456";
        let hash = code_hash(SECRET, id, code);
        assert!(verify_code(SECRET, id, code, &hash));
        assert!(!verify_code(SECRET, id, "654321", &hash));
        assert!(!verify_code(SECRET, PairingId::generate(), code, &hash));
        assert!(!verify_code(b"other-secret-0123456789", id, code, &hash));
        assert_ne!(hash, code);
    }

    #[test]
    fn expiry_uses_real_clock_values() {
        let now = crate::util::now_ms();
        assert!(is_expired(now, now));
        assert!(is_expired(now - 1, now));
        assert!(!is_expired(now + 1_000, now));
        assert_eq!(ttl_ms(300), 300_000);
    }

    #[test]
    fn attempt_budget_is_enforced() {
        assert!(check_attempt("123456", 0).is_ok());
        assert!(check_attempt("123456", MAX_PAIRING_ATTEMPTS - 1).is_ok());
        assert_eq!(
            check_attempt("123456", MAX_PAIRING_ATTEMPTS)
                .unwrap_err()
                .code,
            ErrorCode::PairingTooManyAttempts
        );
        assert_eq!(
            check_attempt("abcdef", 0).unwrap_err().code,
            ErrorCode::PairingCodeInvalid
        );
    }
}
