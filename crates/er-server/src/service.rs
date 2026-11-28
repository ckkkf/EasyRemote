//! Session orchestration shared by REST handlers and the WebSocket channel.
//!
//! Keeping the state machine in one place means an approve sent over REST and
//! an approve sent over the socket take exactly the same path through
//! persistence and presence fan-out.

use crate::auth::AuthContext;
use crate::db::{self, AuditEntry, DeviceRecord, SessionRecord};
use crate::state::AppState;
use crate::ticket::SessionTicket;
use crate::util::now_ms;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::{DeviceId, SessionId, UserId};
use er_proto::api::{
    CandidateDto, CandidateListDto, DeviceDto, RelayAllocation, SessionCreateRequest, SessionDto,
    SessionMode, SessionState,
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
    pub const DEVICE_REGISTER: &str = "device.register";
    pub const DEVICE_DELETE: &str = "device.delete";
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
    let result = state
        .db
        .call_domain(move |conn| Ok(db::insert_audit(conn, &entry)?))
        .await;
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
    })
}

async fn load_record(state: &AppState, session_id: SessionId, now: i64) -> Result<SessionRecord> {
    let record = state
        .db
        .call_domain(move |conn| Ok(db::find_session(conn, session_id)?))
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
        state
            .db
            .call_domain(move |conn| Ok(db::save_session(conn, &saved)?))
            .await?;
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
    let host = state
        .db
        .call_domain(move |conn| Ok(db::find_device(conn, host_id)?))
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
pub async fn create_session(
    state: &AppState,
    controller: &DeviceRecord,
    request: SessionCreateRequest,
    now: i64,
) -> Result<SessionDto> {
    if request.target_device_id == controller.id {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionPermissionDenied,
            "a device cannot control itself",
        ));
    }
    let target = request.target_device_id;
    let host = state
        .db
        .call_domain(move |conn| Ok(db::find_device(conn, target)?))
        .await?
        .ok_or_else(|| {
            EasyRemoteError::new(ErrorCode::DeviceNotFound, "target device does not exist")
        })?;
    if host.revoked {
        return Err(EasyRemoteError::new(
            ErrorCode::DeviceRevoked,
            "target device is revoked",
        ));
    }
    if host.user_id != controller.user_id {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionPermissionDenied,
            "both devices must belong to the same account",
        ));
    }
    let capabilities = parse_capabilities(&host.capabilities)?;
    if !capabilities.can_host {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionPermissionDenied,
            "target device cannot host sessions",
        ));
    }
    let online = state.hub.is_online(host.id);
    if !state.config.require_approval && !online {
        return Err(EasyRemoteError::new(
            ErrorCode::DeviceOffline,
            "target device is offline",
        ));
    }
    let permissions = permissions_for_mode(request.mode, request.permissions);
    let expires_at = now.saturating_add(crate::util::secs_to_ms(state.config.session_ttl));
    let session_id = SessionId::generate();
    let mut ticket = None;
    let mut approved_at = None;
    let session_state = if state.config.require_approval {
        SessionState::Pending
    } else {
        let issued = SessionTicket::new(
            session_id,
            host.id,
            controller.id,
            permissions,
            state.config.ticket_ttl,
            expires_at,
            now,
        );
        ticket = Some(crate::ticket::sign_ticket(
            state.config.ticket_secret.as_bytes(),
            &issued,
        )?);
        approved_at = Some(now);
        SessionState::Approved
    };
    let record = SessionRecord {
        id: session_id,
        host_device_id: host.id,
        controller_device_id: controller.id,
        controller_name: controller.name.clone(),
        state: state_str(session_state).to_string(),
        mode: mode_str(request.mode).to_string(),
        permissions: permissions.to_bits(),
        reason: request.reason,
        ticket,
        relay_json: None,
        created_at: now,
        expires_at,
        approved_at,
        ended_at: None,
    };
    let stored = record.clone();
    state
        .db
        .call_domain(move |conn| Ok(db::insert_session(conn, &stored)?))
        .await?;
    record_audit(
        state,
        audit_action::SESSION_CREATE,
        Some(controller.user_id),
        Some(controller.id),
        Some(session_id.to_string()),
        Some(format!(
            "mode={} target={} state={}",
            mode_str(request.mode),
            host.id,
            state_str(session_state)
        )),
        None,
    )
    .await;
    let dto = session_dto(&record, now)?;
    // The host has to learn about the session in both modes: with
    // require_approval it is asked to approve, and without it the session is
    // already approved but the host still has to start capture, publish
    // candidates and open the peer session. Skipping this notification in
    // auto-approval mode left the host idle and the controller waiting for
    // candidates until it timed out.
    state.hub.send(
        host.id,
        SignalServerToClient::IncomingSession {
            session: dto.clone(),
        },
    );
    if session_state != SessionState::Pending {
        broadcast_state(state, &record);
    }
    Ok(dto)
}

/// Host approves a pending session and receives its ticket.
pub async fn approve_session(
    state: &AppState,
    host: &DeviceRecord,
    session_id: SessionId,
    _pin: Option<String>,
    now: i64,
) -> Result<SessionDto> {
    let mut record = load_record(state, session_id, now).await?;
    if record.host_device_id != host.id {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionPermissionDenied,
            "only the host device may approve this session",
        ));
    }
    let current = parse_state(&record.state)?;
    if current != SessionState::Pending {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionAlreadyActive,
            "session is not awaiting approval",
        ));
    }
    let permissions = SessionPermissions::from_bits(record.permissions);
    let ticket = SessionTicket::new(
        record.id,
        record.host_device_id,
        record.controller_device_id,
        permissions,
        state.config.ticket_ttl,
        record.expires_at,
        now,
    );
    record.ticket = Some(crate::ticket::sign_ticket(
        state.config.ticket_secret.as_bytes(),
        &ticket,
    )?);
    record.state = state_str(SessionState::Approved).to_string();
    record.approved_at = Some(now);
    let stored = record.clone();
    state
        .db
        .call_domain(move |conn| Ok(db::save_session(conn, &stored)?))
        .await?;
    record_audit(
        state,
        audit_action::SESSION_APPROVE,
        Some(host.user_id),
        Some(host.id),
        Some(session_id.to_string()),
        None,
        None,
    )
    .await;
    broadcast_state(state, &record);
    session_dto(&record, now)
}

/// Host rejects a pending session.
pub async fn deny_session(
    state: &AppState,
    host: &DeviceRecord,
    session_id: SessionId,
    reason: &str,
    now: i64,
) -> Result<SessionDto> {
    let mut record = load_record(state, session_id, now).await?;
    if record.host_device_id != host.id {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionPermissionDenied,
            "only the host device may reject this session",
        ));
    }
    let current = parse_state(&record.state)?;
    if current != SessionState::Pending {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionAlreadyActive,
            "session is not awaiting approval",
        ));
    }
    record.state = state_str(SessionState::Rejected).to_string();
    record.ended_at = Some(now);
    record.ticket = None;
    let stored = record.clone();
    state
        .db
        .call_domain(move |conn| Ok(db::save_session(conn, &stored)?))
        .await?;
    let detail = reason.chars().take(200).collect::<String>();
    record_audit(
        state,
        audit_action::SESSION_DENY,
        Some(host.user_id),
        Some(host.id),
        Some(session_id.to_string()),
        Some(detail),
        None,
    )
    .await;
    broadcast_state(state, &record);
    release_relay(state, record.id);
    session_dto(&record, now)
}

/// Either peer ends a session. Ending a finished session is idempotent.
pub async fn end_session(
    state: &AppState,
    device: &DeviceRecord,
    session_id: SessionId,
    reason: &str,
    now: i64,
) -> Result<SessionDto> {
    let mut record = load_record(state, session_id, now).await?;
    if record.host_device_id != device.id && record.controller_device_id != device.id {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionPermissionDenied,
            "device is not a participant of this session",
        ));
    }
    let current = parse_state(&record.state)?;
    if current.is_terminal() {
        return session_dto(&record, now);
    }
    record.state = state_str(SessionState::Ended).to_string();
    record.ended_at = Some(now);
    record.ticket = None;
    let stored = record.clone();
    state
        .db
        .call_domain(move |conn| Ok(db::save_session(conn, &stored)?))
        .await?;
    let detail = reason.chars().take(200).collect::<String>();
    record_audit(
        state,
        audit_action::SESSION_END,
        Some(device.user_id),
        Some(device.id),
        Some(session_id.to_string()),
        Some(detail),
        None,
    )
    .await;
    broadcast_state(state, &record);
    release_relay(state, record.id);
    session_dto(&record, now)
}

fn validate_candidates(candidates: &[CandidateDto]) -> Result<()> {
    if candidates.is_empty() {
        return Err(EasyRemoteError::new(
            crate::error::BAD_REQUEST,
            "candidate list must not be empty",
        ));
    }
    if candidates.len() > MAX_CANDIDATES {
        return Err(EasyRemoteError::new(
            crate::error::BAD_REQUEST,
            "too many candidates in one submission",
        ));
    }
    for candidate in candidates {
        if candidate.kind.is_empty()
            || candidate.protocol.is_empty()
            || candidate.address.is_empty()
            || candidate.address.len() > MAX_CANDIDATE_ADDRESS
        {
            return Err(EasyRemoteError::new(
                crate::error::BAD_REQUEST,
                "candidate fields are invalid",
            ));
        }
    }
    Ok(())
}

/// Merge candidate rows into one deduplicated, priority-sorted list.
fn merge_candidates(records: &[db::CandidateRecord]) -> Result<(Vec<CandidateDto>, u32)> {
    let mut seen = HashSet::new();
    let mut merged = Vec::new();
    let mut generation = 0u32;
    for record in records {
        generation = generation.max(record.generation);
        let parsed: Vec<CandidateDto> = serde_json::from_str(&record.payload).map_err(|err| {
            EasyRemoteError::new(ErrorCode::InternalError, "stored candidates are invalid")
                .with_detail(err.to_string())
        })?;
        for candidate in parsed {
            let key = format!(
                "{}|{}|{}",
                candidate.kind, candidate.address, candidate.protocol
            );
            if seen.insert(key) {
                merged.push(candidate);
            }
        }
    }
    merged.sort_by(|left, right| right.priority.cmp(&left.priority));
    Ok((merged, generation))
}

/// Store candidates and forward them to the peer.
pub async fn submit_candidates(
    state: &AppState,
    device: &DeviceRecord,
    session_id: SessionId,
    generation_hint: Option<u32>,
    candidates: Vec<CandidateDto>,
    now: i64,
) -> Result<CandidateListDto> {
    validate_candidates(&candidates)?;
    let record = load_record(state, session_id, now).await?;
    if record.host_device_id != device.id && record.controller_device_id != device.id {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionPermissionDenied,
            "device is not a participant of this session",
        ));
    }
    if parse_state(&record.state)?.is_terminal() {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionExpired,
            "session already finished",
        ));
    }
    let device_id = device.id;
    let next = state
        .db
        .call_domain(move |conn| Ok(db::next_candidate_generation(conn, session_id, device_id)?))
        .await?;
    let generation = generation_hint.unwrap_or(0).max(next);
    let payload = serde_json::to_string(&candidates)?;
    state
        .db
        .call_domain(move |conn| {
            Ok(db::upsert_candidates(
                conn, session_id, device_id, generation, &payload, now,
            )?)
        })
        .await?;
    let peer = if record.host_device_id == device.id {
        record.controller_device_id
    } else {
        record.host_device_id
    };
    state.hub.send(
        peer,
        SignalServerToClient::Candidates {
            session_id,
            generation,
            candidates,
        },
    );
    list_candidates_inner(state, session_id).await
}

async fn list_candidates_inner(
    state: &AppState,
    session_id: SessionId,
) -> Result<CandidateListDto> {
    let records = state
        .db
        .call_domain(move |conn| Ok(db::list_candidates(conn, session_id)?))
        .await?;
    let (candidates, generation) = merge_candidates(&records)?;
    Ok(CandidateListDto {
        session_id,
        candidates,
        generation,
    })
}

/// List every candidate known for the session.
pub async fn list_candidates(state: &AppState, session_id: SessionId) -> Result<CandidateListDto> {
    list_candidates_inner(state, session_id).await
}

/// Allocate a relay tag for the session and notify both peers.
pub async fn allocate_relay(
    state: &AppState,
    session_id: SessionId,
    now: i64,
) -> Result<RelayAllocation> {
    let relay = state.relay.as_ref().ok_or_else(|| {
        EasyRemoteError::new(
            ErrorCode::NetRelayUnavailable,
            "relay is disabled on this server",
        )
    })?;
    let mut record = load_record(state, session_id, now).await?;
    let current = parse_state(&record.state)?;
    if !matches!(current, SessionState::Approved | SessionState::Active) {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionPermissionDenied,
            "relay can only be allocated for an approved session",
        ));
    }
    let allocation = relay.allocate(session_id, now)?;
    record.relay_json = Some(serde_json::to_string(&allocation)?);
    let stored = record.clone();
    state
        .db
        .call_domain(move |conn| Ok(db::save_session(conn, &stored)?))
        .await?;
    record_audit(
        state,
        audit_action::RELAY_ALLOCATE,
        None,
        None,
        Some(session_id.to_string()),
        Some(format!("expires_at={}", allocation.expires_at)),
        None,
    )
    .await;
    state.hub.send(
        record.host_device_id,
        SignalServerToClient::Relay {
            session_id,
            relay: allocation.clone(),
        },
    );
    state.hub.send(
        record.controller_device_id,
        SignalServerToClient::Relay {
            session_id,
            relay: allocation.clone(),
        },
    );
    Ok(allocation)
}

/// Mark expired sessions on the maintenance tick.
pub async fn expire_sessions(state: &AppState, now: i64) -> Result<usize> {
    let records = state
        .db
        .call_domain(move |conn| Ok(db::list_expired_sessions(conn, now)?))
        .await?;
    let count = records.len();
    for mut record in records {
        record.state = state_str(SessionState::Expired).to_string();
        let stored = record.clone();
        state
            .db
            .call_domain(move |conn| Ok(db::save_session(conn, &stored)?))
            .await?;
        broadcast_state(state, &record);
        release_relay(state, record.id);
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permissions_are_clamped_by_mode() {
        let requested = SessionPermissions {
            video: true,
            audio: true,
            input: true,
            clipboard: true,
            files: true,
            files_write: true,
        };
        let view = permissions_for_mode(SessionMode::View, Some(requested));
        assert!(view.video && view.audio);
        assert!(!view.input && !view.files && !view.clipboard);
        let files = permissions_for_mode(SessionMode::Files, Some(requested));
        assert!(files.files && files.files_write);
        assert!(!files.video && !files.audio && !files.input);
        let control = permissions_for_mode(SessionMode::Control, None);
        assert_eq!(control, SessionPermissions::control());
    }

    #[test]
    fn state_and_mode_roundtrip() {
        for state in [
            SessionState::Pending,
            SessionState::Approved,
            SessionState::Active,
            SessionState::Ended,
            SessionState::Rejected,
            SessionState::Expired,
        ] {
            assert_eq!(parse_state(state_str(state)).unwrap(), state);
        }
        for mode in [SessionMode::Control, SessionMode::View, SessionMode::Files] {
            assert_eq!(parse_mode(mode_str(mode)).unwrap(), mode);
        }
        assert!(parse_state("bogus").is_err());
        assert!(parse_mode("bogus").is_err());
        assert!(parse_platform("bogus").is_err());
    }

    #[test]
    fn platform_parsing_covers_registry() {
        for (raw, expected) in [
            ("windows", Platform::Windows),
            ("macos", Platform::Macos),
            ("linux", Platform::Linux),
            ("android", Platform::Android),
            ("ios", Platform::Ios),
            ("web", Platform::Web),
        ] {
            assert_eq!(parse_platform(raw).unwrap(), expected);
        }
    }

    #[test]
    fn candidate_validation_and_merge() {
        let candidate = CandidateDto {
            kind: "host".into(),
            address: "127.0.0.1:5000".into(),
            priority: CandidateDto::priority_for("host"),
            protocol: "udp".into(),
            related: None,
        };
        assert!(validate_candidates(&[candidate.clone()]).is_ok());
        assert!(validate_candidates(&[]).is_err());
        let too_many = vec![candidate.clone(); MAX_CANDIDATES + 1];
        assert!(validate_candidates(&too_many).is_err());
        let invalid = CandidateDto {
            address: String::new(),
            ..candidate.clone()
        };
        assert!(validate_candidates(&[invalid]).is_err());
        let record = db::CandidateRecord {
            device_id: DeviceId::generate(),
            generation: 3,
            payload: serde_json::to_string(&[candidate.clone(), candidate.clone()]).unwrap(),
        };
        let (merged, generation) = merge_candidates(&[record]).unwrap();
        assert_eq!(merged.len(), 1);
        assert_eq!(generation, 3);
    }

    #[test]
    fn device_dto_parses_stored_capabilities() {
        let caps = Capabilities::baseline(Platform::Macos);
        let user = UserId::generate();
        let device = DeviceRecord {
            id: DeviceId::generate(),
            user_id: user,
            name: "Mac".into(),
            platform: "macos".into(),
            app_version: "0.1.0".into(),
            os_version: "15".into(),
            public_key: "pk".into(),
            fingerprint: "0123456789abcdef".into(),
            capabilities: serde_json::to_string(&caps).unwrap(),
            token_hash: "hash".into(),
            trusted: true,
            revoked: false,
            last_seen: 7,
            created_at: 3,
        };
        let dto = device_dto(&device, true).unwrap();
        assert_eq!(dto.platform, Platform::Macos);
        assert!(dto.online && dto.trusted);
        assert_eq!(dto.last_seen, 7);
        let broken = DeviceRecord {
            capabilities: "not-json".into(),
            ..device
        };
        assert!(device_dto(&broken, false).is_err());
    }
}
