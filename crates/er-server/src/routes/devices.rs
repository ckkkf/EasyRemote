//! Device registration and management.

use crate::auth::{self, AuthContext};
use crate::db::{self, DeviceRecord};
use crate::error::{parse_body, ApiError, ApiResult};
use crate::pagination;
use crate::routes::PageParams;
use crate::routes::{client_addr, parse_device_id};
use crate::service::{audit_action, device_dto, record_audit};
use crate::state::AppState;
use crate::util::{decode_public_key, now_ms};
use crate::{ratelimit, redis_keys};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use er_core::error::ErrorCode;
use er_core::ids::DeviceId;
use er_proto::api::{
    DeviceDto, DevicePinAck, DevicePinDto, DevicePinUpload, DevicePolicyRequest,
    DeviceRegisterRequest, DeviceRegisterResponse, DeviceUpdateRequest, Page,
};

async fn authenticate(state: &AppState, headers: &HeaderMap) -> ApiResult<AuthContext> {
    Ok(auth::authenticate(state, headers).await?)
}

/// 取「当前账号拥有的设备」：归属写进 SQL，越权与不存在返回同一个错误（R4.2）。
async fn owned_device(
    state: &AppState,
    auth_ctx: &AuthContext,
    device_id: DeviceId,
) -> ApiResult<DeviceRecord> {
    db::find_device_owned(state.db.pool(), device_id, auth_ctx.user.id)
        .await?
        .ok_or_else(|| ApiError::new(ErrorCode::DeviceNotFound, "device does not exist"))
}

/// Register a device and return its one-time token.
pub async fn register(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<DeviceRegisterResponse>)> {
    let auth_ctx = authenticate(&state, &headers).await?;
    let request: DeviceRegisterRequest = parse_body(&body)?;
    let name = request.name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(ApiError::new(
            crate::error::BAD_REQUEST,
            "device name must be between 1 and 64 characters",
        ));
    }
    // 公钥合法性由 decode 校验；指纹直接用原始 base64 串算（与服务端存库那份一致）。
    decode_public_key(&request.public_key)?;
    // 一台设备只绑一次：同一个公钥再注册一次，给 2005 而不是悄悄多出一台。
    // 文档（server-architecture.md 第 9 行）一直是这么承诺的，但代码从来没查过。
    if db::find_device_by_public_key(state.db.pool(), auth_ctx.user.id, &request.public_key)
        .await?
        .is_some()
    {
        return Err(ApiError::new(
            ErrorCode::DeviceAlreadyBound,
            "这台设备已经绑定过了",
        ));
    }
    // 与服务端注册时算的是同一段代码：客户端之后要带着它发请求。
    let fingerprint = er_proto::signature::fingerprint_of_public_key(&request.public_key)?;
    let capabilities_json = serde_json::to_string(&request.capabilities)?;
    let platform = request.capabilities.platform.as_str().to_string();
    let os_version = if request.os_version.trim().is_empty() {
        request.capabilities.os_version.clone()
    } else {
        request.os_version.clone()
    };
    let (device_token, token_hash) = auth::generate_device_token();
    // 请求签名密钥：只在这次响应里出现一次，之后服务端只存明文供校验（见 security.md X2）。
    let signing_key = crate::util::random_token("sk", 32);
    let now = now_ms();
    // 设备码与虚拟 IP 在注册时一次分配，之后不变（P3-T2/T4）。
    let device_code = db::allocate_device_code(state.db.pool(), auth_ctx.user.id).await?;
    let virtual_ip = db::allocate_virtual_ip(state.db.pool(), auth_ctx.user.id).await?;
    let can_host = request.capabilities.can_host;
    let record = DeviceRecord {
        id: DeviceId::generate(),
        user_id: auth_ctx.user.id,
        name: name.to_string(),
        platform,
        app_version: request.capabilities.app_version.clone(),
        os_version,
        public_key: request.public_key,
        fingerprint,
        capabilities: capabilities_json,
        token_hash,
        signing_key: Some(signing_key.clone()),
        device_code,
        virtual_ip: Some(virtual_ip),
        policy: "approval".to_string(),
        connect_password_hash: None,
        unattended_confirmed_at: None,
        can_host,
        trusted: false,
        revoked: false,
        last_seen: now,
        created_at: now,
    };
    let id = record.id;
    let stored = record.clone();
    db::insert_device(state.db.pool(), &stored).await?;
    record_audit(
        &state,
        audit_action::DEVICE_REGISTER,
        Some(auth_ctx.user.id),
        auth_ctx.device.as_ref().map(|device| device.id),
        Some(id.to_string()),
        Some(format!("name={name}")),
        client_addr(&headers),
    )
    .await;
    let dto = device_dto(&record, false)?;
    Ok((
        StatusCode::CREATED,
        Json(DeviceRegisterResponse {
            device: dto,
            device_token,
            signing_key,
        }),
    ))
}

/// 按设备码查询（P3-T3）。
///
/// 只在调用者自己的账号内查：跨账号与不存在返回同一个 ER-2001，
/// 并按账号限流，避免把 1e9 的空间当成枚举靶场。
pub async fn get_by_code(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(code): Path<String>,
) -> ApiResult<Json<DeviceDto>> {
    let auth_ctx = authenticate(&state, &headers).await?;
    ratelimit::hit(
        &state,
        &redis_keys::ratelimit_device_code(&format!("lookup:{}", auth_ctx.user.id)),
        state.config.device_code_lookup_limit,
        std::time::Duration::from_secs(60),
    )
    .await?;
    let code = code.trim();
    let record = if code.len() == 9 && code.chars().all(|c| c.is_ascii_digit()) {
        db::find_device_by_code(state.db.pool(), auth_ctx.user.id, code).await?
    } else {
        None
    };
    let record = record
        .ok_or_else(|| ApiError::new(ErrorCode::DeviceNotFound, "no device with this code"))?;
    let online = state.is_online(record.id).await;
    Ok(Json(device_dto(&record, online)?))
}

/// 设置连接策略（P3-T5/T6）。
///
/// * password：必须给连接验证码（≥6 位），Argon2id 存哈希；
/// * unattended：服务端开关打开 + 客户端二次确认时间戳在 ±10 分钟内；
/// * approval：清空验证码与确认时间，回到人工批准。
pub async fn patch_policy(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<DeviceDto>> {
    let auth_ctx = authenticate(&state, &headers).await?;
    let device_id = parse_device_id(&id)?;
    let request: DevicePolicyRequest = parse_body(&body)?;
    let policy = request.policy.trim();
    if !matches!(policy, "approval" | "password" | "unattended") {
        return Err(ApiError::new(
            ErrorCode::RequestInvalid,
            "policy must be approval, password or unattended",
        ));
    }

    let mut password_hash: Option<String> = None;
    let mut confirmed_at: Option<i64> = None;
    match policy {
        "password" => {
            let Some(connect_password) = request.connect_password.as_deref() else {
                return Err(ApiError::new(
                    ErrorCode::RequestInvalid,
                    "connect_password is required when policy is password",
                ));
            };
            if connect_password.chars().count() < 6 {
                return Err(ApiError::new(
                    ErrorCode::RequestInvalid,
                    "connect_password must be at least 6 characters",
                ));
            }
            password_hash = Some(auth::hash_password_async(connect_password.to_string()).await?);
        }
        "unattended" => {
            if !state.unattended_allowed().await {
                return Err(ApiError::new(
                    ErrorCode::UnattendedDisabled,
                    "unattended mode is disabled by the server",
                ));
            }
            let Some(confirmed) = request.confirmed_at else {
                return Err(ApiError::new(
                    ErrorCode::RequestInvalid,
                    "confirmed_at is required when policy is unattended",
                ));
            };
            // 二次确认必须是「刚刚」发生的：10 分钟以外的确认不算数。
            if (now_ms() - confirmed).abs() > 10 * 60 * 1000 {
                return Err(ApiError::new(
                    ErrorCode::RequestInvalid,
                    "confirmed_at is too old or in the future",
                ));
            }
            confirmed_at = Some(confirmed);
        }
        _ => {}
    }

    let updated = db::set_device_policy(
        state.db.pool(),
        device_id,
        auth_ctx.user.id,
        policy,
        password_hash.as_deref(),
        confirmed_at,
    )
    .await?
    .ok_or_else(|| ApiError::new(ErrorCode::DeviceNotFound, "device does not exist"))?;

    record_audit(
        &state,
        audit_action::DEVICE_POLICY,
        Some(auth_ctx.user.id),
        auth_ctx.device.as_ref().map(|device| device.id),
        Some(updated.id.to_string()),
        Some(format!("policy={policy}")),
        client_addr(&headers),
    )
    .await;
    let online = state.is_online(updated.id).await;
    Ok(Json(device_dto(&updated, online)?))
}
/// 被控端上报配对 PIN（P4-T7）。
///
/// 同时写两处：DB 里存 Argon2id 哈希（批准时校验），Redis 里存明文（主控端取用即焚）。
pub async fn upload_pin(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<DevicePinAck>> {
    let auth_ctx = authenticate(&state, &headers).await?;
    let device = auth_ctx.require_device()?.clone();
    let device_id = parse_device_id(&id)?;
    if device.id != device_id {
        return Err(ApiError::new(
            ErrorCode::AuthForbidden,
            "only the device itself may upload its pairing pin",
        ));
    }
    let request: DevicePinUpload = parse_body(&body)?;
    let pin = request.pin.trim();
    let digits_ok =
        (4..=12).contains(&pin.chars().count()) && pin.chars().all(|c| c.is_ascii_digit());
    if !digits_ok {
        return Err(ApiError::new(
            ErrorCode::RequestInvalid,
            "pin must be 4-12 digits",
        ));
    }
    let now = now_ms();
    let ttl_ms = redis_keys::TTL_PIN.as_millis() as i64;
    let hash = auth::hash_password_async(pin.to_string()).await?;
    db::upsert_device_pin(
        state.db.pool(),
        device_id,
        request.session_id,
        &hash,
        now,
        now + ttl_ms,
    )
    .await?;
    state
        .redis
        .set_ex(
            &redis_keys::device_pin(&device_id.to_string()),
            pin,
            redis_keys::TTL_PIN,
        )
        .await?;
    record_audit(
        &state,
        crate::service::audit_action::DEVICE_PIN_UPLOAD,
        Some(auth_ctx.user.id),
        Some(device_id),
        Some(device_id.to_string()),
        None,
        client_addr(&headers),
    )
    .await;
    Ok(Json(DevicePinAck {
        expires_in: redis_keys::TTL_PIN.as_secs(),
    }))
}

/// 主控端取用配对 PIN（P4-T7）：GETDEL，只给一个人看，用后即焚。
pub async fn fetch_pin(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<DevicePinDto>> {
    let auth_ctx = authenticate(&state, &headers).await?;
    let device_id = parse_device_id(&id)?;
    // 归属写进查询：别人的设备一律 404。
    let device = db::find_device_owned(state.db.pool(), device_id, auth_ctx.user.id)
        .await?
        .ok_or_else(|| ApiError::new(ErrorCode::DeviceNotFound, "device does not exist"))?;
    let key = redis_keys::device_pin(&device.id.to_string());
    let Some(pin) = state.redis.take(&key).await? else {
        // 用专门的码，别和「配对码错」混在一起：客户端要能区分
        // 「被控端没开 PIN（走免密）」和「PIN 输错了（重试）」。
        return Err(ApiError::new(
            ErrorCode::DevicePinMissing,
            "this device has no active pairing pin",
        ));
    };
    Ok(Json(DevicePinDto {
        pin,
        expires_in: redis_keys::TTL_PIN.as_secs(),
    }))
}
/// 分页列出调用者名下的设备（游标分页，R8.2）。
pub async fn list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<PageParams>,
) -> ApiResult<Json<Page<DeviceDto>>> {
    let auth_ctx = authenticate(&state, &headers).await?;
    // 设备令牌只能看到自己这台设备（R4.2：不允许用设备令牌枚举同账号其他设备）。
    if let Some(device) = &auth_ctx.device {
        let record = db::find_device_owned(state.db.pool(), device.id, auth_ctx.user.id)
            .await?
            .ok_or_else(|| ApiError::new(ErrorCode::DeviceNotFound, "device does not exist"))?;
        let online = state.is_online(record.id).await;
        let dto = device_dto(&record, online)?;
        return Ok(Json(Page::from_rows(vec![dto], 1, |device| {
            pagination::encode(device.created_at, &device.id.to_string())
        })));
    }
    let limit = pagination::limit_or_default(params.limit)?;
    let after = match params.cursor.as_deref() {
        Some(raw) => Some(pagination::decode(raw)?),
        None => None,
    };
    let rows = db::list_devices_page(
        state.db.pool(),
        auth_ctx.user.id,
        after
            .as_ref()
            .map(|cursor| (cursor.created_at, cursor.id.as_str())),
        limit,
    )
    .await?;
    let mut items = Vec::with_capacity(rows.len());
    for device in rows {
        items.push(device_dto(&device, state.is_online(device.id).await)?);
    }
    Ok(Json(Page::from_rows(items, limit as usize, |device| {
        pagination::encode(device.created_at, &device.id.to_string())
    })))
}

/// Fetch one device.
pub async fn get_one(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<DeviceDto>> {
    let auth_ctx = authenticate(&state, &headers).await?;
    let device_id = parse_device_id(&id)?;
    let device = owned_device(&state, &auth_ctx, device_id).await?;
    Ok(Json(device_dto(&device, state.is_online(device.id).await)?))
}

/// Update the display name or trust flag.
pub async fn patch(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<DeviceDto>> {
    let auth_ctx = authenticate(&state, &headers).await?;
    let device_id = parse_device_id(&id)?;
    owned_device(&state, &auth_ctx, device_id).await?;
    let request: DeviceUpdateRequest = parse_body(&body)?;
    if let Some(name) = request.name.as_deref() {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 64 {
            return Err(ApiError::new(
                crate::error::BAD_REQUEST,
                "device name must be between 1 and 64 characters",
            ));
        }
    }
    let name: Option<String> = request
        .name
        .as_deref()
        .map(|value| value.trim().to_string());
    let trusted = request.trusted;
    let updated = db::update_device(state.db.pool(), device_id, name.as_deref(), trusted)
        .await?
        .ok_or_else(|| ApiError::new(ErrorCode::DeviceNotFound, "device does not exist"))?;
    Ok(Json(device_dto(
        &updated,
        state.is_online(updated.id).await,
    )?))
}

/// Remove a device and disconnect its socket.
/// Revoke a device without deleting it.
///
/// Deleting a device used to be the only way to cut one off, which also erased
/// the audit trail and made the revocation look like an unknown token (ER-1003)
/// instead of an explicit "this device was revoked" (ER-2003). Revoking keeps
/// the row, kicks the live socket and makes every future token check fail with
/// the right code.
pub async fn revoke(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<DeviceDto>> {
    let auth_ctx = authenticate(&state, &headers).await?;
    let device_id = parse_device_id(&id)?;
    owned_device(&state, &auth_ctx, device_id).await?;
    let now = now_ms();
    db::revoke_device(state.db.pool(), device_id, now).await?;
    if state.is_online(device_id).await {
        let _ = state.hub.send(
            device_id,
            er_proto::control::SignalServerToClient::Kicked {
                reason: "device was revoked".to_string(),
            },
        );
    }
    state.hub.unregister(device_id);
    // 撤销联动（P3-T7）：presence 立刻清掉、连接验证码作废、标记待移出网络。
    let revoked_user = db::find_device(state.db.pool(), device_id)
        .await?
        .map(|device| device.user_id);
    if let Some(user_id) = revoked_user {
        state.mark_presence(device_id, user_id, false).await;
    }
    let _ = db::delete_device_pins(state.db.pool(), device_id).await;
    // G19：撤销设备时一并清掉它名下未过期的配对码——
    // 否则撤销之后，手里还拿着配对码的人仍能把设备重新配上。
    let _ = db::delete_pairings_for_device(state.db.pool(), device_id).await;
    if let Err(err) = state
        .redis
        .sadd(
            &redis_keys::network_pending_removal(),
            &device_id.to_string(),
            redis_keys::TTL_PENDING_REMOVAL,
        )
        .await
    {
        tracing::warn!(error = %err.message, "cannot mark the device for network removal");
    }
    let reloaded = db::find_device(state.db.pool(), device_id)
        .await?
        .ok_or_else(|| {
            crate::error::ApiError::from(er_core::error::EasyRemoteError::new(
                er_core::error::ErrorCode::DeviceNotFound,
                "device disappeared while revoking it",
            ))
        })?;
    crate::service::record_audit(
        &state,
        crate::service::audit_action::DEVICE_REVOKE,
        Some(auth_ctx.user.id),
        None,
        Some(device_id.to_string()),
        None,
        None,
    )
    .await;
    Ok(Json(crate::service::device_dto(&reloaded, false)?))
}

pub async fn remove(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let auth_ctx = authenticate(&state, &headers).await?;
    let device_id = parse_device_id(&id)?;
    owned_device(&state, &auth_ctx, device_id).await?;
    // 先清配对再删设备：反过来的话 pairing 行会变成孤儿（device_id 指向不存在的设备）。
    let _ = db::delete_pairings_for_device(state.db.pool(), device_id).await;
    db::delete_device(state.db.pool(), device_id).await?;
    if state.is_online(device_id).await {
        let _ = state.hub.send(
            device_id,
            er_proto::control::SignalServerToClient::Kicked {
                reason: "device was removed".to_string(),
            },
        );
    }
    state.hub.unregister(device_id);
    let now = now_ms();
    let presence = er_proto::control::SignalServerToClient::Presence {
        device_id,
        online: false,
        last_seen_ms: now,
    };
    state
        .broadcast_to_user(auth_ctx.user.id, &presence, None)
        .await;
    record_audit(
        &state,
        audit_action::DEVICE_DELETE,
        Some(auth_ctx.user.id),
        auth_ctx.device.as_ref().map(|device| device.id),
        Some(device_id.to_string()),
        None,
        client_addr(&headers),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}
