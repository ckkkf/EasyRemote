//! Session orchestration shared by REST handlers and the WebSocket channel.
//!
//! Keeping the state machine in one place means an approve sent over REST and
//! an approve sent over the socket take exactly the same path through
//! persistence and presence fan-out.

use crate::auth::AuthContext;
use crate::db::{self, AuditEntry, DeviceRecord, SessionRecord};
use crate::state::AppState;
use crate::util::now_ms;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::{DeviceId, SessionId, UserId};
/// 连接验证码的最大尝试次数（每会话）。
pub const MAX_VERIFY_ATTEMPTS: i64 = 5;

use er_proto::api::{
    DeviceDto, RelayAllocation, SessionCreateRequest, SessionDto, SessionMode, SessionState,
};
use er_proto::capability::{Capabilities, Platform, SessionPermissions};
use er_proto::control::SignalServerToClient;
use std::collections::HashSet;

/// Audit action names.
pub mod audit_action {
    pub const AUTH_REGISTER: &str = "auth.register";
    pub const AUTH_LOGIN: &str = "auth.login";
    pub const AUTH_LOGOUT: &str = "auth.logout";
    pub const AUTH_REFRESH: &str = "auth.refresh";
    /// 改密（G34）：审计里只记「谁改的 + 撤了几个令牌」，不记口令本身。
    pub const AUTH_PASSWORD_CHANGE: &str = "auth.password_change";
    pub const DEVICE_REGISTER: &str = "device.register";
    pub const DEVICE_DELETE: &str = "device.delete";
    /// 连接策略变更（P3-T5）。
    pub const DEVICE_POLICY: &str = "device.policy";
    /// 运营登录（用 bootstrap token 换 `ad1.` 令牌）。
    ///
    /// 以下四个 `ADMIN_*` 以前是 `routes/admin.rs` 里直接写的字符串字面量——
    /// 注册表里没有、文档里也没有，所以「运营写操作全审计」这句话既没法核对
    /// 也没法被闸门守住（2026-11-30 对表时发现）。
    pub const ADMIN_LOGIN: &str = "admin.login";
    pub const ADMIN_BAN: &str = "admin.ban";
    pub const ADMIN_UNBAN: &str = "admin.unban";
    pub const ADMIN_DEVICE_REVOKE: &str = "admin.device.revoke";
    /// 设备上报配对 PIN（被控端 → 服务端）。
    pub const DEVICE_PIN_UPLOAD: &str = "device.pin.upload";
    /// 主控端取用配对 PIN（一次性）。
    pub const DEVICE_PIN_USE: &str = "device.pin.use";
    /// 撤销设备。
    pub const DEVICE_REVOKE: &str = "device.revoke";
    /// 轮换账号虚拟网密钥。
    pub const NETWORK_ROTATE: &str = "network.rotate";
    /// 运营改运行期开关（如一键关无人值守）。
    pub const ADMIN_SWITCH: &str = "admin.switch";
    /// 运营发布版本策略。
    pub const ADMIN_VERSION_PUBLISH: &str = "admin.version.publish";
    /// 运营发布更新产物。
    pub const ADMIN_RELEASE_PUBLISH: &str = "admin.release.publish";
    /// 设备上报运行期姿态（调试器/完整性）。
    pub const CLIENT_POSTURE: &str = "client.posture";
    /// 下发数据面令牌。
    pub const DATA_TOKEN: &str = "data.token";
    /// 主控端提交连接验证码。
    pub const SESSION_VERIFY: &str = "session.verify";
    /// 被控端拒绝连接请求。
    pub const SESSION_REJECT: &str = "session.reject";
    /// 会话进入 active（两端都连上了）。
    pub const SESSION_ACTIVE: &str = "session.active";
    /// WebSocket 握手成功（谁在什么时候连上信令）。
    ///
    /// 以前这个动作是 `ws.rs` 里直接写的字符串字面量——文档里列着，
    /// 注册表里却没有，两边对不上（2026-11-30 对表时发现）。
    pub const WS_CONNECT: &str = "ws.connect";
    pub const PAIRING_START: &str = "pairing.start";
    pub const PAIRING_CONFIRM: &str = "pairing.confirm";
    pub const SESSION_CREATE: &str = "session.create";
    pub const SESSION_APPROVE: &str = "session.approve";
    pub const SESSION_DENY: &str = "session.deny";
    pub const SESSION_END: &str = "session.end";
    pub const RELAY_ALLOCATE: &str = "relay.allocate";
}

/// Maximum candidates accepted per submission.
pub const MAX_CANDIDATES: usize = 32;
/// Maximum length of a candidate address string.
pub const MAX_CANDIDATE_ADDRESS: usize = 128;

/// Best-effort audit write plus a structured log line. Audit failures never
/// fail the user request but are logged loudly.
pub async fn record_audit(
    state: &AppState,
    action: &str,
    actor_user_id: Option<UserId>,
    actor_device_id: Option<DeviceId>,
    target: Option<String>,
    detail: Option<String>,
    remote_addr: Option<String>,
) {
    let at = now_ms();
    let entry = AuditEntry {
        at,
        action: action.to_string(),
        actor_user_id,
        actor_device_id,
        target: target.clone(),
        detail: detail.clone(),
        remote_addr: remote_addr.clone(),
    };
    tracing::info!(
        audit = action,
        user = actor_user_id.map(|id| id.to_string()),
        device = actor_device_id.map(|id| id.to_string()),
        target,
        detail,
        remote = remote_addr
    );
    let result = db::insert_audit(state.db.pool(), &entry).await;
    if let Err(err) = result {
        tracing::error!(error = %err, action, "failed to persist audit entry");
    }
}

/// Parse the platform string stored at registration.
pub fn parse_platform(raw: &str) -> Result<Platform> {
    Ok(match raw {
        "windows" => Platform::Windows,
        "macos" => Platform::Macos,
        "linux" => Platform::Linux,
        "android" => Platform::Android,
        "ios" => Platform::Ios,
        "web" => Platform::Web,
        other => {
            return Err(EasyRemoteError::new(
                ErrorCode::InternalError,
                "stored device platform is invalid",
            )
            .with_detail(other.to_string()))
        }
    })
}

/// Decode stored capabilities.
pub fn parse_capabilities(raw: &str) -> Result<Capabilities> {
    serde_json::from_str(raw).map_err(|err| {
        EasyRemoteError::new(
            ErrorCode::InternalError,
            "stored device capabilities are invalid",
        )
        .with_detail(err.to_string())
    })
}

/// Convert a device row into the public DTO.
pub fn device_dto(device: &DeviceRecord, online: bool) -> Result<DeviceDto> {
    Ok(DeviceDto {
        id: device.id,
        user_id: device.user_id,
        name: device.name.clone(),
        platform: parse_platform(&device.platform)?,
        app_version: device.app_version.clone(),
        online,
        last_seen: device.last_seen,
        created_at: device.created_at,
        trusted: device.trusted,
        revoked: device.revoked,
        fingerprint: device.fingerprint.clone(),
        capabilities: parse_capabilities(&device.capabilities)?,
        device_code: device.device_code.clone(),
        virtual_ip: device.virtual_ip.clone(),
        policy: device.policy.clone(),
        // 只有「策略是 unattended 且已二次确认」才算真正无人值守。
        unattended: device.policy == "unattended" && device.unattended_confirmed_at.is_some(),
        can_host: device.can_host,
    })
}

/// Serialise a session state for storage.
pub fn state_str(state: SessionState) -> &'static str {
    match state {
        SessionState::Pending => "pending",
        SessionState::Approved => "approved",
        SessionState::Active => "active",
        SessionState::Ended => "ended",
        SessionState::Rejected => "rejected",
        SessionState::Expired => "expired",
    }
}

/// Parse a stored state.
pub fn parse_state(raw: &str) -> Result<SessionState> {
    Ok(match raw {
        "pending" => SessionState::Pending,
        "approved" => SessionState::Approved,
        "active" => SessionState::Active,
        "ended" => SessionState::Ended,
        "rejected" => SessionState::Rejected,
        "expired" => SessionState::Expired,
        other => {
            return Err(EasyRemoteError::new(
                ErrorCode::InternalError,
                "stored session state is invalid",
            )
            .with_detail(other.to_string()))
        }
    })
}

/// Serialise a session mode for storage.
pub fn mode_str(mode: SessionMode) -> &'static str {
    match mode {
        SessionMode::Control => "control",
        SessionMode::View => "view",
        SessionMode::Files => "files",
    }
}

/// Parse a stored mode.
pub fn parse_mode(raw: &str) -> Result<SessionMode> {
    Ok(match raw {
        "control" => SessionMode::Control,
        "view" => SessionMode::View,
        "files" => SessionMode::Files,
        other => {
            return Err(EasyRemoteError::new(
                ErrorCode::InternalError,
                "stored session mode is invalid",
            )
            .with_detail(other.to_string()))
        }
    })
}

/// Clamp requested permissions to what the mode allows.
pub fn permissions_for_mode(
    mode: SessionMode,
    requested: Option<SessionPermissions>,
) -> SessionPermissions {
    match mode {
        SessionMode::Control => requested.unwrap_or_else(SessionPermissions::control),
        SessionMode::View => {
            let requested = requested.unwrap_or_else(SessionPermissions::view_only);
            SessionPermissions {
                video: requested.video,
                audio: requested.audio,
                input: false,
                clipboard: false,
                files: false,
                files_write: false,
            }
        }
        SessionMode::Files => {
            let requested = requested.unwrap_or(SessionPermissions {
                video: false,
                audio: false,
                input: false,
                clipboard: false,
                files: true,
                files_write: false,
            });
            SessionPermissions {
                video: false,
                audio: false,
                input: false,
                clipboard: false,
                files: requested.files,
                files_write: requested.files_write,
            }
        }
    }
}

/// Build the wire representation of a session.
pub fn session_dto(record: &SessionRecord, now: i64) -> Result<SessionDto> {
    let relay = record
        .relay_json
        .as_ref()
        .and_then(|raw| serde_json::from_str::<RelayAllocation>(raw).ok())
        .filter(|allocation| allocation.expires_at > now);
    Ok(SessionDto {
        id: record.id,
        host_device_id: record.host_device_id,
        controller_device_id: record.controller_device_id,
        controller_name: record.controller_name.clone(),
        state: parse_state(&record.state)?,
        mode: parse_mode(&record.mode)?,
        permissions: SessionPermissions::from_bits(record.permissions),
        ticket: record.ticket.clone(),
        created_at: record.created_at,
        expires_at: record.expires_at,
        relay,
        path_kind: record.path_kind.clone(),
    })
}

async fn load_record(state: &AppState, session_id: SessionId, now: i64) -> Result<SessionRecord> {
    let record = db::find_session(state.db.pool(), session_id)
        .await?
        .ok_or_else(|| {
            EasyRemoteError::new(ErrorCode::SessionNotFound, "session does not exist")
        })?;
    expire_if_due(state, record, now).await
}

async fn expire_if_due(
    state: &AppState,
    mut record: SessionRecord,
    now: i64,
) -> Result<SessionRecord> {
    let current = parse_state(&record.state)?;
    if !current.is_terminal() && record.expires_at <= now {
        record.state = state_str(SessionState::Expired).to_string();
        let saved = record.clone();
        db::save_session(state.db.pool(), &saved).await?;
        broadcast_state(state, &record);
        release_relay(state, record.id);
        tracing::info!(session_id = %record.id, "session expired");
    }
    Ok(record)
}

/// Drop relay state when a session reaches a terminal state.
fn release_relay(state: &AppState, session_id: SessionId) {
    if let Some(relay) = &state.relay {
        let released = relay.release_session(session_id);
        if released > 0 {
            tracing::debug!(session_id = %session_id, released, "relay allocations released");
        }
    }
}

fn broadcast_state(state: &AppState, record: &SessionRecord) {
    let state_value = match parse_state(&record.state) {
        Ok(value) => value,
        Err(err) => {
            tracing::error!(error = %err, session_id = %record.id, "cannot broadcast invalid state");
            return;
        }
    };
    let message = SignalServerToClient::SessionState {
        session_id: record.id,
        state: state_value,
        permissions: SessionPermissions::from_bits(record.permissions),
    };
    state.hub.send(record.host_device_id, message.clone());
    state.hub.send(record.controller_device_id, message);
}

/// Load a session and verify the caller may see it.
pub async fn load_session_for_auth(
    state: &AppState,
    auth: &AuthContext,
    session_id: SessionId,
    now: i64,
) -> Result<(SessionRecord, DeviceRecord)> {
    let record = load_record(state, session_id, now).await?;
    let host_id = record.host_device_id;
    let host = db::find_device(state.db.pool(), host_id)
        .await?
        .ok_or_else(|| EasyRemoteError::new(ErrorCode::DeviceNotFound, "host device is missing"))?;
    if host.user_id != auth.user.id {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionPermissionDenied,
            "session belongs to another account",
        ));
    }
    if let Some(device) = &auth.device {
        if device.id != record.host_device_id && device.id != record.controller_device_id {
            return Err(EasyRemoteError::new(
                ErrorCode::SessionPermissionDenied,
                "device is not a participant of this session",
            ));
        }
    }
    Ok((record, host))
}

/// Create a session from the controller device towards a host device.
pub(crate) mod candidates;
mod session;

pub use candidates::{list_candidates, submit_candidates};
pub use session::{
    allocate_relay, approve_session, create_session, deny_session, end_session, ensure_data_secret,
    expire_sessions, issue_connect_params, record_session_path, report_active, take_connect_params,
    verify_session_password,
};

#[cfg(test)]
mod tests;
