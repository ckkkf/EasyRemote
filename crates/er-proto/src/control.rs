//! WebSocket signalling contract between a device and the control plane.
//!
//! The WebSocket is a control channel only: it carries presence, session
//! authorisation and candidate exchange. Media and file payloads never travel
//! through it.
//!
//! Each frame is a crate::framing::Frame of kind Signal whose payload is a JSON
//! value from SignalClientToServer or SignalServerToClient.

use crate::api::{CandidateDto, RelayAllocation, SessionDto, SessionState};
use crate::capability::SessionPermissions;
use er_core::ids::{DeviceId, SessionId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SignalClientToServer {
    /// First message on the socket. Authenticates with the device token issued
    /// at device registration.
    Hello {
        device_id: DeviceId,
        device_token: String,
        protocol_version: u16,
    },
    /// Application level heartbeat; the server answers with Pong.
    Ping { nonce: u64, sent_at_ms: i64 },
    /// Publish local candidates for a session.
    Candidates {
        session_id: SessionId,
        generation: u32,
        candidates: Vec<CandidateDto>,
    },
    /// Host answer to an incoming session request.
    Approve {
        session_id: SessionId,
        pin: Option<String>,
    },
    /// Host refusal.
    Reject {
        session_id: SessionId,
        reason: String,
    },
    /// Either side ends the session.
    End {
        session_id: SessionId,
        reason: String,
    },
    /// Ask for the current device presence snapshot.
    Resync,
    /// Graceful close.
    Bye,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SignalServerToClient {
    /// Handshake accepted.
    Welcome {
        device_id: DeviceId,
        server_time_ms: i64,
        heartbeat_ms: u64,
        protocol_version: u16,
    },
    Pong {
        nonce: u64,
        sent_at_ms: i64,
        server_time_ms: i64,
    },
    /// Presence change of another device owned by the same account.
    Presence {
        device_id: DeviceId,
        online: bool,
        last_seen_ms: i64,
    },
    /// A controller asks to connect: the host must approve.
    IncomingSession { session: SessionDto },
    /// Session state transition.
    SessionState {
        session_id: SessionId,
        state: SessionState,
        permissions: SessionPermissions,
    },
    /// Peer candidates arrived.
    Candidates {
        session_id: SessionId,
        generation: u32,
        candidates: Vec<CandidateDto>,
    },
    /// Relay allocation is ready for this session.
    Relay {
        session_id: SessionId,
        relay: RelayAllocation,
    },
    /// Server-side error; the socket stays usable unless fatal is true.
    Error {
        code: er_core::error::ErrorCode,
        message: String,
        fatal: bool,
    },
    /// The device token was revoked; the agent must re-register.
    Kicked { reason: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_roundtrip() {
        let msg = SignalClientToServer::Hello {
            device_id: DeviceId::generate(),
            device_token: "tok".into(),
            protocol_version: 1,
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("\"type\":\"hello\""));
        let back: SignalClientToServer = serde_json::from_str(&json).unwrap();
        match back {
            SignalClientToServer::Hello { device_token, .. } => assert_eq!(device_token, "tok"),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn presence_roundtrip() {
        let msg = SignalServerToClient::Presence {
            device_id: DeviceId::generate(),
            online: true,
            last_seen_ms: 1_700_000_000_000,
        };
        let json = serde_json::to_string(&msg).unwrap();
        let back: SignalServerToClient = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            back,
            SignalServerToClient::Presence { online: true, .. }
        ));
    }

    #[test]
    fn error_variant_carries_code() {
        let msg = SignalServerToClient::Error {
            code: er_core::error::ErrorCode::SessionRejectedByHost,
            message: "denied".into(),
            fatal: false,
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("SESSION_REJECTED_BY_HOST"));
    }
}
