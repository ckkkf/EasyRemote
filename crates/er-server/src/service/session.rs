//! 会话生命周期（从 `service.rs` 拆出，R3 单文件 ≤800 行）。
//!
//! 这里放**状态迁移**：建会话、放行、验证连接码、拒绝、结束、过期。
//! 拆出来的原因：状态机是这块最容易出错的地方，单独成文件后
//! 评审时可以只看这一个文件就判断「状态迁移全不全」。

use crate::db::{self, DeviceRecord, SessionRecord};
use crate::state::AppState;
use crate::ticket::SessionTicket;
use crate::util::now_ms;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::SessionId;
use er_proto::api::SessionDto;

use super::*;

pub async fn create_session(
    state: &AppState,
    controller: &DeviceRecord,
    request: SessionCreateRequest,
    now: i64,
    remote: Option<String>,
) -> Result<SessionDto> {
    let host = validate_target(state, controller, request.target_device_id).await?;
    let auto_approve = decide_auto_approve(state, &host).await?;
    let record = build_record(state, controller, &host, &request, auto_approve, now)?;

    let stored = record.clone();
    db::insert_session(state.db.pool(), &stored).await?;
    record_audit(
        state,
        audit_action::SESSION_CREATE,
        Some(controller.user_id),
        Some(controller.id),
        Some(record.id.to_string()),
        Some(format!(
            "mode={} target={} state={} policy={}",
            record.mode, host.id, record.state, host.policy
        )),
        remote,
    )
    .await;

    let dto = session_dto(&record, now)?;
    // 被控端必须知道这次会话：approval 模式下是「请求放行」，
    // 自动放行模式下是「开始采集、发布候选、建对端会话」。
    // 少发这一条会让被控端一直闲着、主控端等到超时。
    state.hub.send(
        host.id,
        SignalServerToClient::IncomingSession {
            session: dto.clone(),
        },
    );
    if record.state != state_str(SessionState::Pending) {
        issue_connect_params(state, &record).await?;
        broadcast_state(state, &record);
    }
    Ok(dto)
}

/// 校验「能不能连这台设备」：不能控自己、目标存在、未撤销、同账号、能当被控端。
async fn validate_target(
    state: &AppState,
    controller: &DeviceRecord,
    target: er_core::ids::DeviceId,
) -> Result<DeviceRecord> {
    if target == controller.id {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionPermissionDenied,
            "a device cannot control itself",
        ));
    }
    let host = db::find_device(state.db.pool(), target)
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
    Ok(host)
}

/// 策略裁决（P4-T1）：服务端 require_approval 优先（强制人工），
/// 其次 unattended（设备已二次确认 + 服务端允许）；password/approval 都要等。
async fn decide_auto_approve(state: &AppState, host: &DeviceRecord) -> Result<bool> {
    let unattended_ready = host.policy == "unattended"
        && host.unattended_confirmed_at.is_some()
        && state.unattended_allowed().await;
    let auto_approve = !state.config.require_approval && unattended_ready;
    // 只有「自动放行」才要求被控端在线；要人批准的场景（approval/password）
    // 允许先建 pending，被控端上线后再处理。
    if auto_approve && !state.is_online(host.id).await {
        return Err(EasyRemoteError::new(
            ErrorCode::DeviceOffline,
            "target device is offline",
        ));
    }
    Ok(auto_approve)
}

/// 组装待落库的会话记录（自动放行时顺带签票）。
fn build_record(
    state: &AppState,
    controller: &DeviceRecord,
    host: &DeviceRecord,
    request: &SessionCreateRequest,
    auto_approve: bool,
    now: i64,
) -> Result<SessionRecord> {
    let permissions = permissions_for_mode(request.mode, request.permissions);
    let expires_at = now.saturating_add(crate::util::secs_to_ms(state.config.session_ttl));
    let session_id = SessionId::generate();
    let mut ticket = None;
    let mut approved_at = None;
    let session_state = if !auto_approve {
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
    Ok(SessionRecord {
        id: session_id,
        host_device_id: host.id,
        controller_device_id: controller.id,
        controller_name: controller.name.clone(),
        state: state_str(session_state).to_string(),
        mode: mode_str(request.mode).to_string(),
        permissions: permissions.to_bits(),
        reason: request.reason.clone(),
        ticket,
        relay_json: None,
        created_at: now,
        expires_at,
        approved_at,
        ended_at: None,
        activated_at: None,
        host_activated_at: None,
        controller_activated_at: None,
        path_kind: None,
        path_reported_at: None,
    })
}

/// 生成并暂存一次性建连参数（P4-T5）：只给主控端，取一次即焚。
///
/// TTL 与 PIN 一致（120s）：参数里有对端虚拟 IP，不该在缓存里躺太久。
pub async fn issue_connect_params(state: &AppState, record: &SessionRecord) -> Result<()> {
    let host = db::find_device(state.db.pool(), record.host_device_id)
        .await?
        .ok_or_else(|| {
            EasyRemoteError::new(ErrorCode::DeviceNotFound, "host device disappeared")
        })?;
    let params = er_proto::api::ConnectParamsDto {
        host_virtual_ip: host.virtual_ip.clone(),
        gamestream_port: state.config.gamestream_port,
        requires_pin: host.connect_password_hash.is_some(),
        expires_at: now_ms() + crate::redis_keys::TTL_PIN.as_millis() as i64,
    };
    let payload = serde_json::to_string(&params).map_err(|err| {
        EasyRemoteError::new(ErrorCode::InternalError, "cannot encode connect params")
            .with_detail(err.to_string())
    })?;
    state
        .redis
        .set_ex(
            &crate::redis_keys::connect_params(
                &record.id.to_string(),
                &record.controller_device_id.to_string(),
            ),
            &payload,
            crate::redis_keys::TTL_PIN,
        )
        .await?;
    Ok(())
}

/// 取（或生成）会话级数据通道密钥（P9-T1）。
///
/// 密钥只发给**被控端**：它要在虚拟 IP 上验签数据令牌；主控端只拿签名后的令牌。
/// 存 Redis，TTL 与会话一致——会话结束密钥自动消失。
pub async fn ensure_data_secret(state: &AppState, record: &SessionRecord) -> Result<String> {
    let key = crate::redis_keys::data_secret(&record.id.to_string());
    if let Some(existing) = state.redis.get(&key).await? {
        return Ok(existing);
    }
    let secret = hex::encode(crate::util::random_bytes(32));
    let ttl = std::time::Duration::from_millis((record.expires_at - now_ms()).max(1_000) as u64);
    state.redis.set_ex(&key, &secret, ttl).await?;
    Ok(secret)
}
/// 取用一次性建连参数；已被取过则返回 None（上层转 404）。
pub async fn take_connect_params(
    state: &AppState,
    record: &SessionRecord,
    device_id: er_core::ids::DeviceId,
) -> Result<Option<er_proto::api::ConnectParamsDto>> {
    let key = crate::redis_keys::connect_params(&record.id.to_string(), &device_id.to_string());
    let Some(payload) = state.redis.take(&key).await? else {
        return Ok(None);
    };
    Ok(serde_json::from_str(&payload).ok())
}
/// 校验连接验证码并放行会话（P4-T2）。
///
/// 只有主控端能调；每会话最多 5 次，计数存 Redis（TTL 与会话一致）。
/// 第 6 次直接判失败并把会话转 rejected，防止在线爆破。
pub async fn verify_session_password(
    state: &AppState,
    controller: &DeviceRecord,
    session_id: SessionId,
    password: &str,
    now: i64,
    remote: Option<String>,
) -> Result<SessionDto> {
    let mut record = load_record(state, session_id, now).await?;
    if record.controller_device_id != controller.id {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionPermissionDenied,
            "only the controller may verify this session",
        ));
    }
    if parse_state(&record.state)? != SessionState::Pending {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionAlreadyActive,
            "session is not awaiting verification",
        ));
    }
    let host = db::find_device(state.db.pool(), record.host_device_id)
        .await?
        .ok_or_else(|| {
            EasyRemoteError::new(ErrorCode::DeviceNotFound, "host device disappeared")
        })?;
    let Some(hash) = host.connect_password_hash.clone() else {
        return Err(EasyRemoteError::new(
            ErrorCode::RequestInvalid,
            "this device does not use a connect password",
        ));
    };
    let key = crate::redis_keys::ratelimit_session_verify(&session_id.to_string());
    let attempts = state
        .redis
        .incr_with_ttl(&key, crate::redis_keys::TTL_RATELIMIT)
        .await?;
    if attempts > MAX_VERIFY_ATTEMPTS {
        reject_session(state, &mut record, "too many connect attempts", now).await?;
        return Err(EasyRemoteError::new(
            ErrorCode::SessionRejectedByHost,
            "too many connect attempts; the session was rejected",
        ));
    }
    if !crate::auth::verify_password_async(hash, password.to_string()).await {
        if attempts >= MAX_VERIFY_ATTEMPTS {
            reject_session(state, &mut record, "too many connect attempts", now).await?;
        }
        return Err(EasyRemoteError::new(
            ErrorCode::SessionPermissionDenied,
            "connect password does not match",
        ));
    }
    // 验证通过：签票、置 approved、扇出状态。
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
    db::save_session(state.db.pool(), &record).await?;
    let _ = state.redis.del(&key).await;
    issue_connect_params(state, &record).await?;
    record_audit(
        state,
        crate::service::audit_action::SESSION_VERIFY,
        Some(controller.user_id),
        Some(controller.id),
        Some(session_id.to_string()),
        Some(format!("attempts={attempts}")),
        remote,
    )
    .await;
    broadcast_state(state, &record);
    session_dto(&record, now)
}

/// 把会话判为 rejected 并落库 + 扇出（验证码爆破、主机拒绝共用）。
pub(super) async fn reject_session(
    state: &AppState,
    record: &mut SessionRecord,
    reason: &str,
    now: i64,
) -> Result<()> {
    record.state = state_str(SessionState::Rejected).to_string();
    record.ended_at = Some(now);
    record.reason = Some(reason.to_string());
    db::save_session(state.db.pool(), record).await?;
    record_audit(
        state,
        crate::service::audit_action::SESSION_REJECT,
        None,
        Some(record.host_device_id),
        Some(record.id.to_string()),
        Some(reason.to_string()),
        None,
    )
    .await;
    broadcast_state(state, record);
    Ok(())
}

/// 记录实际选路（P5-T8）：参与方各报一次，后到的不覆盖先到的。
///
/// 不参与鉴权，只做可观测：直连率靠它算，不靠猜。
pub async fn record_session_path(
    state: &AppState,
    device: &DeviceRecord,
    session_id: SessionId,
    kind: &str,
    now: i64,
) -> Result<SessionDto> {
    if !matches!(kind, "direct" | "relay") {
        return Err(EasyRemoteError::new(
            ErrorCode::RequestInvalid,
            "path kind must be direct or relay",
        ));
    }
    let mut record = load_record(state, session_id, now).await?;
    if record.host_device_id != device.id && record.controller_device_id != device.id {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionNotFound,
            "session does not exist",
        ));
    }
    if record.path_kind.is_none() {
        record.path_kind = Some(kind.to_string());
        record.path_reported_at = Some(now);
        db::save_session(state.db.pool(), &record).await?;
        crate::metrics::record_path_kind(kind);
    }
    session_dto(&record, now)
}
/// 两端上报「已连上」（P4-T4）。
///
/// 单边上报只记时间戳；两边都到齐才置 active 并写 activated_at。
/// 重复上报是幂等的（保留首次时间）。
pub async fn report_active(
    state: &AppState,
    device: &DeviceRecord,
    session_id: SessionId,
    now: i64,
) -> Result<SessionDto> {
    let mut record = load_record(state, session_id, now).await?;
    let current = parse_state(&record.state)?;
    if !matches!(current, SessionState::Approved | SessionState::Active) {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionAlreadyActive,
            "session is not approved yet",
        ));
    }
    if device.id == record.host_device_id {
        record.host_activated_at.get_or_insert(now);
    } else if device.id == record.controller_device_id {
        record.controller_activated_at.get_or_insert(now);
    } else {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionPermissionDenied,
            "only the two participants may report activation",
        ));
    }
    if current == SessionState::Approved
        && record.host_activated_at.is_some()
        && record.controller_activated_at.is_some()
    {
        record.state = state_str(SessionState::Active).to_string();
        record.activated_at = Some(now);
        record_audit(
            state,
            crate::service::audit_action::SESSION_ACTIVE,
            Some(device.user_id),
            Some(device.id),
            Some(session_id.to_string()),
            None,
            None,
        )
        .await;
    }
    db::save_session(state.db.pool(), &record).await?;
    broadcast_state(state, &record);
    session_dto(&record, now)
}
/// 被控端放行一个待处理会话，并拿到本次会话的票据。
pub async fn approve_session(
    state: &AppState,
    host: &DeviceRecord,
    session_id: SessionId,
    pin: Option<String>,
    now: i64,
    remote: Option<String>,
) -> Result<SessionDto> {
    let mut record = load_record(state, session_id, now).await?;
    if record.host_device_id != host.id {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionPermissionDenied,
            "only the host device may approve this session",
        ));
    }
    let current = parse_state(&record.state)?;
    if current == SessionState::Approved {
        // 幂等：重复批准返回当前状态，不再签新票、不再写审计。
        return session_dto(&record, now);
    }
    if current != SessionState::Pending {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionAlreadyActive,
            "session is not awaiting approval",
        ));
    }
    // 被控端上报过一次性配对 PIN 时，批准必须带上它（P4-T3，N10）。
    if let Some(pin_hash) = db::find_active_device_pin(state.db.pool(), host.id, now).await? {
        let Some(pin) = pin else {
            return Err(EasyRemoteError::new(
                ErrorCode::SessionPermissionDenied,
                "this session requires the pairing pin",
            ));
        };
        if !crate::auth::verify_password_async(pin_hash, pin).await {
            return Err(EasyRemoteError::new(
                ErrorCode::SessionPermissionDenied,
                "pairing pin does not match",
            ));
        }
        let _ = db::consume_device_pin(state.db.pool(), host.id).await;
        record_audit(
            state,
            crate::service::audit_action::DEVICE_PIN_USE,
            Some(host.user_id),
            Some(host.id),
            Some(session_id.to_string()),
            None,
            remote.clone(),
        )
        .await;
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
    db::save_session(state.db.pool(), &stored).await?;
    // 批准后立刻备好一次性建连参数（P4-T5）。
    issue_connect_params(state, &record).await?;
    record_audit(
        state,
        audit_action::SESSION_APPROVE,
        Some(host.user_id),
        Some(host.id),
        Some(session_id.to_string()),
        None,
        remote,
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
    remote: Option<String>,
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
    db::save_session(state.db.pool(), &stored).await?;
    let detail = reason.chars().take(200).collect::<String>();
    record_audit(
        state,
        audit_action::SESSION_DENY,
        Some(host.user_id),
        Some(host.id),
        Some(session_id.to_string()),
        Some(detail),
        remote,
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
    remote: Option<String>,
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
    db::save_session(state.db.pool(), &stored).await?;
    let detail = reason.chars().take(200).collect::<String>();
    record_audit(
        state,
        audit_action::SESSION_END,
        Some(device.user_id),
        Some(device.id),
        Some(session_id.to_string()),
        Some(detail),
        remote,
    )
    .await;
    broadcast_state(state, &record);
    release_relay(state, record.id);
    session_dto(&record, now)
}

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
    db::save_session(state.db.pool(), &stored).await?;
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

/// 维护周期里把到期会话标成 expired。
///
/// 数据库侧一条 UPDATE 搞定（见 `db::expire_sessions_bulk`），
/// 循环里只剩内存操作：扇出状态、释放中继。**循环内不再碰数据库**（R8.1）。
pub async fn expire_sessions(state: &AppState, now: i64) -> Result<usize> {
    let records = db::expire_sessions_bulk(state.db.pool(), now).await?;
    let count = records.len();
    for record in &records {
        broadcast_state(state, record);
        release_relay(state, record.id);
    }
    Ok(count)
}
