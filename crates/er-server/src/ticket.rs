//! **legacy（P0-T6）**：本模块只服务 legacy 自研会话（`st1.*` 票据 / `rly1.*` 中继令牌）。
//! 新模型下「一次性建连参数」由 `service` 直接下发，不再经过这里；等 legacy 会话在 P12
//! 退役时整模块删除。它仍被 `er-server` 的集成测试引用，因此暂不删除导出。
//!
//! Session tickets and relay credentials.
//!
//! A session ticket binds the peer handshake to the control plane decision:
//!
//!   HMAC-SHA256(ticket_secret, "st1|session|host|controller|permissions|exp")
//!
//! The token is short lived and is verified by both peers through
//! verify_ticket, which is exported for the agent crate. Relay tokens use the
//! same construction over "relay|tag|session|exp".

use crate::util::{b64url_decode, b64url_encode, constant_time_eq, hmac_sha256, secs_to_ms};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::{DeviceId, SessionId};
use er_proto::capability::SessionPermissions;
use serde::{Deserialize, Serialize};

/// Ticket token version prefix.
pub const TICKET_PREFIX: &str = "st1";
/// Relay token version prefix.
pub const RELAY_TOKEN_PREFIX: &str = "rly1";

/// Claims bound into a session ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTicket {
    pub session_id: SessionId,
    pub host_device_id: DeviceId,
    pub controller_device_id: DeviceId,
    pub permissions: SessionPermissions,
    pub issued_at: i64,
    pub expires_at: i64,
}

impl SessionTicket {
    /// Build a ticket that expires after ttl_secs, clamped to the session's own
    /// expiry.
    pub fn new(
        session_id: SessionId,
        host_device_id: DeviceId,
        controller_device_id: DeviceId,
        permissions: SessionPermissions,
        ttl_secs: u64,
        session_expires_at: i64,
        now_ms: i64,
    ) -> Self {
        let requested = now_ms.saturating_add(secs_to_ms(ttl_secs));
        Self {
            session_id,
            host_device_id,
            controller_device_id,
            permissions,
            issued_at: now_ms,
            expires_at: requested.min(session_expires_at),
        }
    }

    fn signing_message(&self) -> String {
        format!(
            "{TICKET_PREFIX}|{}|{}|{}|{}|{}",
            self.session_id,
            self.host_device_id,
            self.controller_device_id,
            self.permissions.to_bits(),
            self.expires_at
        )
    }
}

#[derive(Serialize, Deserialize)]
struct TicketEnvelope {
    session_id: SessionId,
    host_device_id: DeviceId,
    controller_device_id: DeviceId,
    permissions: SessionPermissions,
    issued_at: i64,
    expires_at: i64,
}

impl From<&SessionTicket> for TicketEnvelope {
    fn from(ticket: &SessionTicket) -> Self {
        Self {
            session_id: ticket.session_id,
            host_device_id: ticket.host_device_id,
            controller_device_id: ticket.controller_device_id,
            permissions: ticket.permissions,
            issued_at: ticket.issued_at,
            expires_at: ticket.expires_at,
        }
    }
}

impl From<TicketEnvelope> for SessionTicket {
    fn from(envelope: TicketEnvelope) -> Self {
        Self {
            session_id: envelope.session_id,
            host_device_id: envelope.host_device_id,
            controller_device_id: envelope.controller_device_id,
            permissions: envelope.permissions,
            issued_at: envelope.issued_at,
            expires_at: envelope.expires_at,
        }
    }
}

/// Sign a ticket for delivery to both peers.
pub fn sign_ticket(secret: &[u8], ticket: &SessionTicket) -> Result<String> {
    let envelope = TicketEnvelope::from(ticket);
    let payload = serde_json::to_vec(&envelope)?;
    let signature = hmac_sha256(secret, ticket.signing_message().as_bytes());
    Ok(format!(
        "{TICKET_PREFIX}.{}.{}",
        b64url_encode(&payload),
        b64url_encode(&signature)
    ))
}

/// Verify a ticket. Exported for the agent so both sides validate identically.
pub fn verify_ticket(secret: &[u8], token: &str, now_ms: i64) -> Result<SessionTicket> {
    let mut parts = token.split('.');
    let (version, payload_b64, signature_b64) =
        match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(v), Some(p), Some(s), None) => (v, p, s),
            _ => {
                return Err(EasyRemoteError::new(
                    ErrorCode::SessionTicketInvalid,
                    "session ticket must have three segments",
                ))
            }
        };
    if version != TICKET_PREFIX {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionTicketInvalid,
            "unsupported session ticket version",
        ));
    }
    let payload = b64url_decode(payload_b64).map_err(|_| {
        EasyRemoteError::new(
            ErrorCode::SessionTicketInvalid,
            "session ticket payload is malformed",
        )
    })?;
    let envelope: TicketEnvelope = serde_json::from_slice(&payload).map_err(|_| {
        EasyRemoteError::new(
            ErrorCode::SessionTicketInvalid,
            "session ticket payload is malformed",
        )
    })?;
    let ticket = SessionTicket::from(envelope);
    let signature = b64url_decode(signature_b64).map_err(|_| {
        EasyRemoteError::new(
            ErrorCode::SessionTicketInvalid,
            "session ticket signature is malformed",
        )
    })?;
    let expected = hmac_sha256(secret, ticket.signing_message().as_bytes());
    if !constant_time_eq(&expected, &signature) {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionTicketInvalid,
            "session ticket signature mismatch",
        ));
    }
    if ticket.expires_at <= now_ms {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionExpired,
            "session ticket expired",
        ));
    }
    Ok(ticket)
}

/// Sign a relay allocation token over tag, session and expiry.
pub fn sign_relay_token(secret: &[u8], tag: u32, session_id: SessionId, expires_at: i64) -> String {
    let message = format!("relay|{tag}|{session_id}|{expires_at}");
    let signature = hmac_sha256(secret, message.as_bytes());
    // The tag is embedded so a client can address the allocation without a
    // second round trip; it is covered by the MAC above.
    format!(
        "{RELAY_TOKEN_PREFIX}.{tag}.{expires_at}.{}",
        b64url_encode(&signature)
    )
}

/// Verify a relay token for the expected tag and session.
pub fn verify_relay_token(
    secret: &[u8],
    token: &str,
    tag: u32,
    session_id: SessionId,
    now_ms: i64,
) -> Result<()> {
    let mut parts = token.split('.');
    // version.tag.expires.signature
    let (version, token_tag, expires, signature_b64) = match (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) {
        (Some(v), Some(t), Some(e), Some(s), None) => (v, t, e, s),
        _ => {
            return Err(EasyRemoteError::new(
                ErrorCode::NetRelayRejected,
                "relay token must have four segments",
            ))
        }
    };
    if version != RELAY_TOKEN_PREFIX {
        return Err(EasyRemoteError::new(
            ErrorCode::NetRelayRejected,
            "unsupported relay token",
        ));
    }
    let embedded_tag = token_tag.parse::<u32>().map_err(|_| {
        EasyRemoteError::new(ErrorCode::NetRelayRejected, "relay token tag is malformed")
    })?;
    if embedded_tag != tag {
        return Err(EasyRemoteError::new(
            ErrorCode::NetRelayRejected,
            "relay token tag mismatch",
        ));
    }
    let expires_at = expires.parse::<i64>().map_err(|_| {
        EasyRemoteError::new(ErrorCode::NetRelayRejected, "relay token is malformed")
    })?;
    if expires_at <= now_ms {
        return Err(EasyRemoteError::new(
            ErrorCode::NetRelayRejected,
            "relay allocation expired",
        ));
    }
    let signature = b64url_decode(signature_b64).map_err(|_| {
        EasyRemoteError::new(
            ErrorCode::NetRelayRejected,
            "relay token signature is malformed",
        )
    })?;
    let message = format!("relay|{tag}|{session_id}|{expires_at}");
    let expected = hmac_sha256(secret, message.as_bytes());
    if !constant_time_eq(&expected, &signature) {
        return Err(EasyRemoteError::new(
            ErrorCode::NetRelayRejected,
            "relay token mismatch",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::now_ms;

    const SECRET: &[u8] = b"ticket-unit-secret-0123456789";

    fn sample_ticket(now: i64) -> SessionTicket {
        SessionTicket::new(
            SessionId::generate(),
            DeviceId::generate(),
            DeviceId::generate(),
            SessionPermissions::control(),
            120,
            now + 600_000,
            now,
        )
    }

    #[test]
    fn ticket_roundtrip_and_binding() {
        let now = now_ms();
        let ticket = sample_ticket(now);
        let token = sign_ticket(SECRET, &ticket).unwrap();
        let verified = verify_ticket(SECRET, &token, now).unwrap();
        assert_eq!(verified, ticket);
        assert_eq!(
            verified.permissions.to_bits(),
            SessionPermissions::control().to_bits()
        );
        assert!(token.starts_with("st1."));
    }

    #[test]
    fn ticket_rejects_tamper_and_wrong_secret() {
        let now = now_ms();
        let ticket = sample_ticket(now);
        let token = sign_ticket(SECRET, &ticket).unwrap();
        let mut parts: Vec<String> = token.split('.').map(str::to_string).collect();
        parts[2] = b64url_encode(&[0u8; 32]);
        assert_eq!(
            verify_ticket(SECRET, &parts.join("."), now)
                .unwrap_err()
                .code,
            ErrorCode::SessionTicketInvalid
        );
        assert_eq!(
            verify_ticket(b"different-secret-0123456789", &token, now)
                .unwrap_err()
                .code,
            ErrorCode::SessionTicketInvalid
        );
        assert!(verify_ticket(SECRET, "garbage", now).is_err());
    }

    /// 改载荷里的权限位、留原签名 → 必须失败。
    /// 这是最值得防的一种篡改：主控端把「只看」改成「可控制」。
    #[test]
    fn a_ticket_cannot_be_upgraded_by_editing_the_payload() {
        let now = now_ms();
        let mut ticket = sample_ticket(now);
        ticket.permissions = SessionPermissions::view_only();
        let token = sign_ticket(SECRET, &ticket).unwrap();

        let parts: Vec<&str> = token.split('.').collect();
        let payload = b64url_decode(parts[1]).expect("payload");
        let mut value: serde_json::Value = serde_json::from_slice(&payload).expect("json");
        // 把权限位换成「完整控制」。
        value["permissions"] = serde_json::Value::from(SessionPermissions::control().to_bits());
        let tampered_payload = serde_json::to_vec(&value).expect("json");
        let tampered = format!(
            "{}.{}.{}",
            parts[0],
            b64url_encode(&tampered_payload),
            parts[2]
        );
        assert_eq!(
            verify_ticket(SECRET, &tampered, now).unwrap_err().code,
            ErrorCode::SessionTicketInvalid,
            "editing permissions must invalidate the ticket"
        );
    }

    #[test]
    fn ticket_expires_and_is_clamped_to_session() {
        let now = now_ms();
        let mut ticket = sample_ticket(now);
        ticket.expires_at = now - 1;
        let token = sign_ticket(SECRET, &ticket).unwrap();
        assert_eq!(
            verify_ticket(SECRET, &token, now).unwrap_err().code,
            ErrorCode::SessionExpired
        );
        let clamped = SessionTicket::new(
            SessionId::generate(),
            DeviceId::generate(),
            DeviceId::generate(),
            SessionPermissions::view_only(),
            120,
            now + 1_000,
            now,
        );
        assert_eq!(clamped.expires_at, now + 1_000);
    }

    #[test]
    fn relay_token_roundtrip_and_rejections() {
        let now = now_ms();
        let session = SessionId::generate();
        let token = sign_relay_token(SECRET, 42, session, now + 60_000);
        verify_relay_token(SECRET, &token, 42, session, now).unwrap();
        assert_eq!(
            verify_relay_token(SECRET, &token, 43, session, now)
                .unwrap_err()
                .code,
            ErrorCode::NetRelayRejected
        );
        assert_eq!(
            verify_relay_token(SECRET, &token, 42, SessionId::generate(), now)
                .unwrap_err()
                .code,
            ErrorCode::NetRelayRejected
        );
        assert_eq!(
            verify_relay_token(SECRET, &token, 42, session, now + 120_000)
                .unwrap_err()
                .code,
            ErrorCode::NetRelayRejected
        );
        assert!(verify_relay_token(SECRET, "bad", 42, session, now).is_err());
    }
}
