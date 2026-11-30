//! Session tickets.
//!
//! The control plane authorises a session and returns an opaque ticket. Both
//! peers mix the ticket digest into the Noise prologue, which means:
//!
//! * a peer cannot open a session the control plane did not authorise,
//! * a ticket minted for session A cannot be used for session B,
//! * the relay only ever sees ciphertext, because keys never leave the peers.
//!
//! Format: base64url(payload_json) "." base64url(HMAC-SHA256(secret, payload)).

use crate::identity::now_ms;
use crate::CryptoError;
use er_core::ids::{DeviceId, SessionId};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

/// Claims carried by a session ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTicket {
    pub session_id: SessionId,
    pub host_device_id: DeviceId,
    pub controller_device_id: DeviceId,
    /// Permission bit flags, see er_proto::capability::SessionPermissions.
    pub permissions: u8,
    pub issued_at_ms: i64,
    pub expires_at_ms: i64,
    /// Random 8-byte nonce so that two tickets for the same session differ.
    pub nonce: [u8; 8],
}

impl SessionTicket {
    pub fn new(
        session_id: SessionId,
        host_device_id: DeviceId,
        controller_device_id: DeviceId,
        permissions: u8,
        ttl_secs: u64,
    ) -> Self {
        let mut nonce = [0u8; 8];
        use rand::RngCore;
        rand::rngs::OsRng.fill_bytes(&mut nonce);
        let issued_at_ms = now_ms();
        Self {
            session_id,
            host_device_id,
            controller_device_id,
            permissions,
            issued_at_ms,
            expires_at_ms: issued_at_ms + (ttl_secs as i64) * 1000,
            nonce,
        }
    }

    pub fn is_expired(&self, now_ms: i64) -> bool {
        now_ms >= self.expires_at_ms
    }
}

fn b64url_encode(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn b64url_decode(value: &str) -> Result<Vec<u8>, CryptoError> {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(value)
        .map_err(|_| CryptoError::TicketInvalid)
}

/// Sign a ticket with the control-plane secret.
pub fn sign_ticket(secret: &[u8], ticket: &SessionTicket) -> Result<String, CryptoError> {
    let payload = serde_json::to_vec(ticket)
        .map_err(|e| CryptoError::Storage(format!("serialise ticket: {e}")))?;
    let mut mac =
        HmacSha256::new_from_slice(secret).map_err(|_| CryptoError::InvalidKeyMaterial)?;
    mac.update(&payload);
    let signature = mac.finalize().into_bytes();
    Ok(format!(
        "{}.{}",
        b64url_encode(&payload),
        b64url_encode(&signature)
    ))
}

/// Verify and parse a ticket. Constant-time signature comparison.
pub fn verify_ticket(
    secret: &[u8],
    token: &str,
    now_ms: i64,
) -> Result<SessionTicket, CryptoError> {
    let (payload_b64, sig_b64) = token.split_once('.').ok_or(CryptoError::TicketInvalid)?;
    let payload = b64url_decode(payload_b64)?;
    let signature = b64url_decode(sig_b64)?;
    if signature.len() != 32 {
        return Err(CryptoError::TicketInvalid);
    }
    let mut mac =
        HmacSha256::new_from_slice(secret).map_err(|_| CryptoError::InvalidKeyMaterial)?;
    mac.update(&payload);
    let expected = mac.finalize().into_bytes();
    if expected.as_slice().ct_eq(signature.as_slice()).unwrap_u8() != 1 {
        return Err(CryptoError::TicketInvalid);
    }
    let ticket: SessionTicket =
        serde_json::from_slice(&payload).map_err(|_| CryptoError::TicketInvalid)?;
    if ticket.is_expired(now_ms) {
        return Err(CryptoError::TicketExpired);
    }
    Ok(ticket)
}

/// Digest used as the Noise prologue. Binding the full token (payload + MAC)
/// means a corrupted ticket changes the derived keys instead of silently
/// falling back to an unauthenticated channel.
pub fn ticket_digest(token: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"EasyRemote/v1/ticket-prologue");
    hasher.update(token.as_bytes());
    hasher.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"unit-test-ticket-secret";

    fn ticket() -> SessionTicket {
        SessionTicket::new(
            SessionId::generate(),
            DeviceId::generate(),
            DeviceId::generate(),
            0b0001_1111,
            120,
        )
    }

    #[test]
    fn sign_verify_roundtrip() {
        let t = ticket();
        let token = sign_ticket(SECRET, &t).unwrap();
        let back = verify_ticket(SECRET, &token, now_ms()).unwrap();
        assert_eq!(back, t);
    }

    #[test]
    fn tampered_payload_is_rejected() {
        let token = sign_ticket(SECRET, &ticket()).unwrap();
        let (payload, sig) = token.split_once('.').unwrap();
        let mut bytes = b64url_decode(payload).unwrap();
        bytes[10] ^= 0xff;
        let forged = format!("{}.{}", b64url_encode(&bytes), sig);
        assert!(matches!(
            verify_ticket(SECRET, &forged, now_ms()),
            Err(CryptoError::TicketInvalid)
        ));
    }

    #[test]
    fn wrong_secret_is_rejected() {
        let token = sign_ticket(SECRET, &ticket()).unwrap();
        assert!(verify_ticket(b"another-secret", &token, now_ms()).is_err());
    }

    #[test]
    fn expired_ticket_is_rejected() {
        let t = ticket();
        let token = sign_ticket(SECRET, &t).unwrap();
        let err = verify_ticket(SECRET, &token, t.expires_at_ms + 1).unwrap_err();
        assert_eq!(err, CryptoError::TicketExpired);
    }

    #[test]
    fn malformed_tokens_are_rejected() {
        assert!(verify_ticket(SECRET, "no-dot", now_ms()).is_err());
        assert!(verify_ticket(SECRET, "a.b", now_ms()).is_err());
        assert!(verify_ticket(SECRET, "", now_ms()).is_err());
    }

    #[test]
    fn digest_binds_full_token() {
        let a = sign_ticket(SECRET, &ticket()).unwrap();
        let b = sign_ticket(SECRET, &ticket()).unwrap();
        assert_ne!(a, b, "nonce must make tickets unique");
        assert_ne!(ticket_digest(&a), ticket_digest(&b));
    }

    #[test]
    fn permissions_are_preserved() {
        let mut t = ticket();
        t.permissions = 0b0010_1010;
        let token = sign_ticket(SECRET, &t).unwrap();
        let back = verify_ticket(SECRET, &token, now_ms()).unwrap();
        assert_eq!(back.permissions, 0b0010_1010);
    }
}
