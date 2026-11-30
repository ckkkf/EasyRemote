//! Pairing codes for adding a trusted device.
//!
//! A six digit code is shown on the host; the person at the new device types it.
//! The code is never stored in clear text: the server stores
//! HMAC-SHA256(salt, code) and compares in constant time.
//!
//! The code space is only 10^6, so pairing must additionally be protected by
//! attempt limits and a short TTL (enforced by the caller). [PairingVerifier]
//! implements the attempt counter.

use crate::CryptoError;
use hmac::{Hmac, Mac};
use rand::Rng;
use sha2::Sha256;
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

/// Number of attempts allowed before the code is burned.
pub const MAX_ATTEMPTS: u8 = 5;

/// Generate a uniformly distributed six digit code (000000-999999).
pub fn generate_code() -> String {
    // Uniform over the full 0..1_000_000 space.
    let mut rng = rand::thread_rng();
    let value: u32 = rng.gen_range(0..1_000_000);
    format!("{value:06}")
}

/// Validate the textual shape of a code (six ASCII digits).
pub fn is_well_formed(code: &str) -> bool {
    code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())
}

/// Hash a code with a per-pairing salt.
pub fn hash_code(salt: &[u8], code: &str) -> [u8; 32] {
    let mut mac = HmacSha256::new_from_slice(salt).expect("HMAC accepts any key length");
    mac.update(code.as_bytes());
    mac.finalize().into_bytes().into()
}

/// Attempt-limited verifier held by the control plane.
#[derive(Debug, Clone)]
pub struct PairingVerifier {
    salt: Vec<u8>,
    expected: [u8; 32],
    attempts_left: u8,
}

impl PairingVerifier {
    pub fn new(salt: &[u8], code: &str) -> Self {
        Self {
            salt: salt.to_vec(),
            expected: hash_code(salt, code),
            attempts_left: MAX_ATTEMPTS,
        }
    }

    pub fn attempts_left(&self) -> u8 {
        self.attempts_left
    }

    pub fn is_burned(&self) -> bool {
        self.attempts_left == 0
    }

    /// Check a candidate code in constant time.
    pub fn verify(&mut self, candidate: &str) -> Result<(), CryptoError> {
        if self.is_burned() {
            return Err(CryptoError::TooManyAttempts);
        }
        if !is_well_formed(candidate) {
            self.attempts_left -= 1;
            return Err(CryptoError::PairingMismatch);
        }
        // hash_code is deterministic given the stored salt; the comparison below
        // is constant time over the fixed-size digests.
        let candidate_hash = hash_code(&self.salt, candidate);
        if candidate_hash.ct_eq(&self.expected).unwrap_u8() == 1 {
            Ok(())
        } else {
            self.attempts_left -= 1;
            Err(CryptoError::PairingMismatch)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_codes_are_six_digits() {
        for _ in 0..500 {
            let code = generate_code();
            assert!(is_well_formed(&code), "bad code {code}");
        }
    }

    #[test]
    fn codes_vary() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..100 {
            seen.insert(generate_code());
        }
        assert!(
            seen.len() > 90,
            "codes are not random enough: {}",
            seen.len()
        );
    }

    #[test]
    fn well_formed_rules() {
        assert!(is_well_formed("000000"));
        assert!(!is_well_formed("12345"));
        assert!(!is_well_formed("1234567"));
        assert!(!is_well_formed("12a456"));
        assert!(!is_well_formed(" 12345"));
    }

    #[test]
    fn correct_code_verifies() {
        let salt = b"unique-salt";
        let code = "424242";
        let mut verifier = PairingVerifier::new(salt, code);
        verifier.verify(code).unwrap();
        assert_eq!(verifier.attempts_left(), MAX_ATTEMPTS);
    }

    #[test]
    fn wrong_code_consumes_attempts() {
        let mut verifier = PairingVerifier::new(b"salt", "123456");
        for i in 1..=MAX_ATTEMPTS {
            assert!(matches!(
                verifier.verify("000000"),
                Err(CryptoError::PairingMismatch)
            ));
            assert_eq!(verifier.attempts_left(), MAX_ATTEMPTS - i);
        }
        assert!(verifier.is_burned());
        assert!(matches!(
            verifier.verify("123456"),
            Err(CryptoError::TooManyAttempts)
        ));
    }

    #[test]
    fn malformed_candidate_consumes_attempt() {
        let mut verifier = PairingVerifier::new(b"salt", "123456");
        assert!(verifier.verify("abcdef").is_err());
        assert_eq!(verifier.attempts_left(), MAX_ATTEMPTS - 1);
    }

    #[test]
    fn salt_changes_hash() {
        let a = hash_code(b"salt-a", "123456");
        let b = hash_code(b"salt-b", "123456");
        assert_ne!(a, b);
    }
}
