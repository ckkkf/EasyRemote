//! Control-plane REST contract (HTTP/JSON).
//!
//! Conventions:
//! * paths are versioned under /api/v1,
//! * every error response body is an ErrorBody with a stable ER-code,
//! * timestamps are Unix milliseconds (UTC),
//! * secrets never appear in responses except the one-time device token and the
//!   session ticket, both of which are short lived.

use crate::capability::{Capabilities, SessionPermissions};
use er_core::error::ErrorCode;
use er_core::ids::{DeviceId, PairingId, SessionId, UserId};
use serde::{Deserialize, Serialize};

/// Unix timestamp in milliseconds.
pub type TimestampMs = i64;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UserDto {
    pub id: UserId,
    pub email: String,
    pub display_name: String,
    pub created_at: TimestampMs,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterRequest {
    pub email: String,
    pub password: String,
    pub display_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
    /// Human readable name of the device performing the login; recorded in the
    /// login audit trail.
    #[serde(default)]
    pub device_hint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefreshRequest {
    pub refresh_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenPair {
    pub access_token: String,
    pub refresh_token: String,
    /// Access token lifetime in seconds.
    pub expires_in: u64,
    pub refresh_expires_in: u64,
    pub user: UserDto,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceRegisterRequest {
    pub name: String,
    pub capabilities: Capabilities,
    /// Base64 Ed25519 public key (32 bytes).
    pub public_key: String,
    #[serde(default)]
    pub os_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeviceDto {
    pub id: DeviceId,
    pub user_id: UserId,
    pub name: String,
    pub platform: crate::capability::Platform,
    pub app_version: String,
    pub online: bool,
    pub last_seen: TimestampMs,
    pub created_at: TimestampMs,
    /// True once the user approved this device for inbound connections.
    pub trusted: bool,
    /// True once the device was revoked; its tokens no longer authenticate.
    pub revoked: bool,
    /// First 16 hex chars of SHA-256 of the device public key, shown to the user
    /// so a paired device can be recognised out of band.
    pub fingerprint: String,
    pub capabilities: Capabilities,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceRegisterResponse {
    pub device: DeviceDto,
    /// One-time device token; the agent stores it in the OS secret store.
    pub device_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceUpdateRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub trusted: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    /// Created, waiting for the host to approve.
    Pending,
    Approved,
    /// Both peers connected and the handshake completed.
    Active,
    Ended,
    Rejected,
    Expired,
}

impl SessionState {
    pub fn is_terminal(self) -> bool {
        matches!(self, SessionState::Ended | SessionState::Rejected | SessionState::Expired)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionMode {
    /// Interactive screen control.
    Control,
    /// Read-only screen sharing.
    View,
    /// File transfer only.
    Files,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionCreateRequest {
    pub target_device_id: DeviceId,
    #[serde(default)]
    pub permissions: Option<SessionPermissions>,
    pub mode: SessionMode,
    /// Free-form client note shown in the host's approval dialog.
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionDto {
    pub id: SessionId,
    pub host_device_id: DeviceId,
    pub controller_device_id: DeviceId,
    pub controller_name: String,
    pub state: SessionState,
    pub mode: SessionMode,
    pub permissions: SessionPermissions,
    /// Short-lived, single-use ticket the peer handshake binds to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<String>,
    pub created_at: TimestampMs,
    pub expires_at: TimestampMs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<RelayAllocation>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionApproveRequest {
    /// PIN shown on the host, typed by the controller when the host requires it.
    #[serde(default)]
    pub pin: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionDenyRequest {
    pub reason: String,
}

/// ICE-style candidate descriptor. The protocol is intentionally self-describing
/// so a future transport (QUIC, WebTransport) can add kinds without a version
/// bump.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateDto {
    /// "host" | "srflx" | "relay"
    pub kind: String,
    /// Socket address, e.g. "192.168.1.10:53412" or "[2001:db8::1]:53412".
    pub address: String,
    /// Higher is better; hosts beat server-reflexive beats relay.
    pub priority: u32,
    pub protocol: String,
    /// Related address for reflexive candidates (the base host candidate).
    #[serde(default)]
    pub related: Option<String>,
}

impl CandidateDto {
    pub fn priority_for(kind: &str) -> u32 {
        match kind {
            "host" => 100,
            "srflx" => 80,
            "relay" => 10,
            _ => 1,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CandidateSubmitRequest {
    pub candidates: Vec<CandidateDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CandidateListDto {
    pub session_id: SessionId,
    pub candidates: Vec<CandidateDto>,
    pub generation: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelayAllocation {
    /// UDP address of the relay, e.g. "relay.example.com:3478".
    pub endpoint: String,
    /// Allocation tag carried in every relay datagram.
    pub tag: u32,
    /// Opaque relay credential; the relay verifies it per datagram.
    pub token: String,
    pub expires_at: TimestampMs,
    /// Layer-3 relay bandwidth cap in kbit/s (0 = unlimited).
    pub max_kbps: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeConfigDto {
    pub protocol_version: u16,
    pub min_app_version: String,
    pub session_ticket_ttl_secs: u64,
    pub require_approval: bool,
    pub relay_enabled: bool,
    pub clipboard_max_bytes: usize,
    pub file_chunk_size: u32,
    pub heartbeat_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionDto {
    pub latest_version: String,
    pub min_supported_version: String,
    pub protocol_version: u16,
    pub release_notes_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthDto {
    pub status: String,
    pub version: String,
    pub uptime_secs: u64,
    pub database: String,
}

/// Canonical error body returned by every endpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

impl From<er_core::error::EasyRemoteError> for ErrorBody {
    fn from(err: er_core::error::EasyRemoteError) -> Self {
        Self { code: err.code, message: err.message, detail: err.detail, request_id: None }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingStartRequest {
    /// Device that should become trusted.
    pub device_id: DeviceId,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingDto {
    pub id: PairingId,
    pub device_id: DeviceId,
    /// Six digit code displayed to the user on the *other* device.
    pub code: String,
    pub created_at: TimestampMs,
    pub expires_at: TimestampMs,
    pub confirmed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingConfirmRequest {
    pub pairing_id: PairingId,
    pub code: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::Platform;

    #[test]
    fn session_state_terminal_flags() {
        assert!(SessionState::Ended.is_terminal());
        assert!(SessionState::Rejected.is_terminal());
        assert!(!SessionState::Active.is_terminal());
        assert!(!SessionState::Pending.is_terminal());
    }

    #[test]
    fn candidate_priority_order() {
        assert!(CandidateDto::priority_for("host") > CandidateDto::priority_for("srflx"));
        assert!(CandidateDto::priority_for("srflx") > CandidateDto::priority_for("relay"));
    }

    #[test]
    fn error_body_serialises_code() {
        let body: ErrorBody = er_core::error::EasyRemoteError::new(ErrorCode::DeviceOffline, "offline")
            .into();
        let json = serde_json::to_string(&body).unwrap();
        assert!(json.contains("DEVICE_OFFLINE"));
        assert!(!json.contains("request_id"));
    }

    #[test]
    fn device_register_roundtrip() {
        let req = DeviceRegisterRequest {
            name: "MacBook".into(),
            capabilities: Capabilities::baseline(Platform::Macos),
            public_key: "AAAA".into(),
            os_version: "15.0".into(),
        };
        let json = serde_json::to_string(&req).unwrap();
        let back: DeviceRegisterRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back.name, req.name);
    }

    #[test]
    fn session_create_defaults_permissions() {
        let req: SessionCreateRequest = serde_json::from_str(
            r#"{"target_device_id":"dev_00000000000000000000000000","mode":"control"}"#,
        )
        .unwrap();
        assert!(req.permissions.is_none());
        assert!(req.reason.is_none());
    }
}
