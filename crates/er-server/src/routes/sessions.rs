//! Session lifecycle endpoints.

use crate::auth;
use crate::db;
use crate::error::{parse_body, ApiError, ApiResult};
use crate::pagination;
use crate::routes::client_addr;
use crate::routes::parse_session_id;
use crate::routes::PageParams;
use crate::service;
use crate::state::AppState;
use crate::util::now_ms;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use er_core::error::ErrorCode;
use er_proto::api::{
    CandidateListDto, CandidateSubmitRequest, ConnectParamsDto, DataChannelDto, DataSecretDto,
    Page, RelayAllocation, SessionApproveRequest, SessionCreateRequest, SessionDenyRequest,
    SessionDto, SessionPathReport, SessionVerifyRequest,
};
use serde::Deserialize;

/// Optional body for end-session requests.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionEndRequest {
    #[serde(default)]
    pub reason: Option<String>,
}

fn validate_reason(reason: &str) -> ApiResult<()> {
    if reason.chars().count() > 200 {
        return Err(ApiError::new(
            crate::error::BAD_REQUEST,
            "reason must be at most 200 characters",
        ));
    }
    Ok(())
}

/// Create a session from the authenticated controller device.
pub async fn create(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<SessionDto>)> {
    let auth_ctx = auth::authenticate(&state, &headers).await?;
    // 会话发起方必须是设备身份（R4.3）：客户端要先把自己注册成设备、拿设备令牌，
    // 才能发起会话。只有用户令牌时这里会 403 —— 那是设计，不是 bug。
    let controller = auth_ctx.require_device()?.clone();
    let request: SessionCreateRequest = parse_body(&body)?;
    if let Some(reason) = request.reason.as_deref() {
        validate_reason(reason)?;
    }
    let dto = service::create_session(
        &state,
        &controller,
        request,
        now_ms(),
        client_addr(&headers),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(dto)))
}

/// 分页列出调用者可见的会话（游标分页，R8.2）。
///
/// 设备令牌调用时只看自己参与的会话——过滤条件写进 SQL，不在内存里筛。
pub async fn list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<PageParams>,
) -> ApiResult<Json<Page<SessionDto>>> {
    let auth_ctx = auth::authenticate(&state, &headers).await?;
    let limit = pagination::limit_or_default(params.limit)?;
    let before = match params.cursor.as_deref() {
        Some(raw) => Some(pagination::decode(raw)?),
        None => None,
    };
    let participant = auth_ctx.device.as_ref().map(|device| device.id);
    let records = db::list_sessions_page(
        state.db.pool(),
        auth_ctx.user.id,
        participant,
        before
            .as_ref()
            .map(|cursor| (cursor.created_at, cursor.id.as_str())),
        limit,
    )
    .await?;
    let now = now_ms();
    let mut items = Vec::with_capacity(records.len());
    for record in records {
        items.push(service::session_dto(&record, now)?);
    }
    Ok(Json(Page::from_rows(items, limit as usize, |session| {
        pagination::encode(session.created_at, &session.id.to_string())
    })))
}

/// Fetch one session.
pub async fn get_one(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<SessionDto>> {
    let auth_ctx = auth::authenticate(&state, &headers).await?;
    let session_id = parse_session_id(&id)?;
    let (record, _host) =
        service::load_session_for_auth(&state, &auth_ctx, session_id, now_ms()).await?;
    Ok(Json(service::session_dto(&record, now_ms())?))
}

/// Host approves the session.
pub async fn approve(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<SessionDto>> {
    let auth_ctx = auth::authenticate(&state, &headers).await?;
    let host = auth_ctx.require_device()?.clone();
    let session_id = parse_session_id(&id)?;
    let request: SessionApproveRequest = if body.is_empty() {
        SessionApproveRequest { pin: None }
    } else {
        parse_body(&body)?
    };
    let dto = service::approve_session(
        &state,
        &host,
        session_id,
        request.pin,
        now_ms(),
        client_addr(&headers),
    )
    .await?;
    Ok(Json(dto))
}

/// 校验连接验证码（P4-T2）：主控端调用，5 次上限。
pub async fn verify(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<SessionDto>> {
    let auth_ctx = auth::authenticate(&state, &headers).await?;
    let controller = auth_ctx.require_device()?.clone();
    let session_id = parse_session_id(&id)?;
    let request: SessionVerifyRequest = parse_body(&body)?;
    let dto = service::verify_session_password(
        &state,
        &controller,
        session_id,
        &request.connect_password,
        now_ms(),
        client_addr(&headers),
    )
    .await?;
    Ok(Json(dto))
}

/// 上报「已连上」（P4-T4）：两端各调一次，齐了才 active。
pub async fn active(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<SessionDto>> {
    let auth_ctx = auth::authenticate(&state, &headers).await?;
    let device = auth_ctx.require_device()?.clone();
    let session_id = parse_session_id(&id)?;
    let dto = service::report_active(&state, &device, session_id, now_ms()).await?;
    Ok(Json(dto))
}
/// 把会话级数据通道密钥交给被控端（P9-T1）。
///
/// 只有被控端能取：它要在虚拟 IP 上验签数据令牌。主控端拿的是签名后的令牌，不需要密钥。
pub async fn data_secret(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<DataSecretDto>> {
    let auth_ctx = auth::authenticate(&state, &headers).await?;
    let device = auth_ctx.require_device()?.clone();
    let session_id = parse_session_id(&id)?;
    let record = db::find_session(state.db.pool(), session_id)
        .await?
        .ok_or_else(|| ApiError::new(ErrorCode::SessionNotFound, "session does not exist"))?;
    if record.host_device_id != device.id {
        // 非被控端：与会话不存在同一个响应。
        return Err(ApiError::new(
            ErrorCode::SessionNotFound,
            "session does not exist",
        ));
    }
    if !matches!(record.state.as_str(), "approved" | "active") {
        return Err(ApiError::new(
            ErrorCode::SessionAlreadyActive,
            "session is not open for data transfer",
        ));
    }
    let secret = crate::service::ensure_data_secret(&state, &record).await?;
    Ok(Json(DataSecretDto {
        secret,
        port: state.config.data_port,
        expires_at: record.expires_at,
    }))
}
/// 签发会话级数据通道令牌（P9-T2）。
///
/// 只有会话的两个参与方能拿；令牌绑会话与两端设备，TTL 取「会话剩余」与配置上限的较小值。
pub async fn data_token(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<DataChannelDto>> {
    let auth_ctx = auth::authenticate(&state, &headers).await?;
    let device = auth_ctx.require_device()?.clone();
    let session_id = parse_session_id(&id)?;
    let record = db::find_session(state.db.pool(), session_id)
        .await?
        .ok_or_else(|| ApiError::new(ErrorCode::SessionNotFound, "session does not exist"))?;
    // 归属与状态：非参与方一律 404（不泄露会话是否存在），已结束的会话直接拒。
    if record.host_device_id != device.id && record.controller_device_id != device.id {
        return Err(ApiError::new(
            ErrorCode::SessionNotFound,
            "session does not exist",
        ));
    }
    if !matches!(record.state.as_str(), "approved" | "active") {
        return Err(ApiError::new(
            ErrorCode::SessionAlreadyActive,
            "session is not open for data transfer",
        ));
    }
    // 用**会话级密钥**签名（不是控制面的 ticket_secret）：数据服务只该认这把钥匙。
    let secret = crate::service::ensure_data_secret(&state, &record).await?;
    let (token, claims) = crate::data_token::issue(
        secret.as_bytes(),
        record.id,
        record.host_device_id,
        record.controller_device_id,
        // 权限位来自会话记录（会话建立时双方谈定的那份），进令牌一起签名。
        er_proto::capability::SessionPermissions::from_bits(record.permissions),
        record.expires_at,
        state.config.data_token_ttl_ms as i64,
    )?;
    crate::service::record_audit(
        &state,
        crate::service::audit_action::DATA_TOKEN,
        Some(device.user_id),
        Some(device.id),
        Some(record.id.to_string()),
        Some(format!("expires_at={}", claims.expires_at)),
        client_addr(&headers),
    )
    .await;
    Ok(Json(DataChannelDto {
        token,
        port: state.config.data_port,
        expires_at: claims.expires_at,
        max_file_bytes: state.config.max_file_bytes,
        max_clipboard_bytes: state.config.max_clipboard_bytes,
        max_concurrent_transfers: state.config.max_concurrent_transfers,
    }))
}
/// 取用一次性建连参数（P4-T5）：只有参与方能取，且只能取一次。
pub async fn connect(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<ConnectParamsDto>> {
    let auth_ctx = auth::authenticate(&state, &headers).await?;
    let device = auth_ctx.require_device()?.clone();
    let session_id = parse_session_id(&id)?;
    let record = db::find_session(state.db.pool(), session_id)
        .await?
        .ok_or_else(|| ApiError::new(ErrorCode::SessionNotFound, "session does not exist"))?;
    if record.host_device_id != device.id && record.controller_device_id != device.id {
        return Err(ApiError::new(
            ErrorCode::SessionNotFound,
            "session does not exist",
        ));
    }
    match service::take_connect_params(&state, &record, device.id).await? {
        Some(params) => Ok(Json(params)),
        None => Err(ApiError::new(
            ErrorCode::SessionNotFound,
            "connect parameters were already used or expired",
        )),
    }
}
/// 上报实际选路（P5-T8）：direct / relay，只记第一次。
pub async fn report_path(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<SessionDto>> {
    let auth_ctx = auth::authenticate(&state, &headers).await?;
    let device = auth_ctx.require_device()?.clone();
    let session_id = parse_session_id(&id)?;
    let request: SessionPathReport = parse_body(&body)?;
    let dto =
        service::record_session_path(&state, &device, session_id, &request.kind, now_ms()).await?;
    Ok(Json(dto))
}
/// Host rejects the session.
pub async fn deny(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<SessionDto>> {
    let auth_ctx = auth::authenticate(&state, &headers).await?;
    let host = auth_ctx.require_device()?.clone();
    let session_id = parse_session_id(&id)?;
    let request: SessionDenyRequest = parse_body(&body)?;
    if request.reason.trim().is_empty() {
        return Err(ApiError::new(
            crate::error::BAD_REQUEST,
            "deny reason must not be empty",
        ));
    }
    validate_reason(&request.reason)?;
    let dto = service::deny_session(
        &state,
        &host,
        session_id,
        &request.reason,
        now_ms(),
        client_addr(&headers),
    )
    .await?;
    Ok(Json(dto))
}

/// Either peer ends the session.
pub async fn end(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<SessionDto>> {
    let auth_ctx = auth::authenticate(&state, &headers).await?;
    let device = auth_ctx.require_device()?.clone();
    let session_id = parse_session_id(&id)?;
    let request: SessionEndRequest = if body.is_empty() {
        SessionEndRequest::default()
    } else {
        parse_body(&body)?
    };
    let reason = request
        .reason
        .unwrap_or_else(|| "client requested".to_string());
    validate_reason(&reason)?;
    let dto = service::end_session(
        &state,
        &device,
        session_id,
        &reason,
        now_ms(),
        client_addr(&headers),
    )
    .await?;
    Ok(Json(dto))
}

/// Submit local candidates and receive the merged list.
pub async fn submit_candidates(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<CandidateListDto>)> {
    let auth_ctx = auth::authenticate(&state, &headers).await?;
    let device = auth_ctx.require_device()?.clone();
    let session_id = parse_session_id(&id)?;
    let request: CandidateSubmitRequest = parse_body(&body)?;
    let list = service::submit_candidates(
        &state,
        &device,
        session_id,
        None,
        request.candidates,
        now_ms(),
    )
    .await?;
    Ok((StatusCode::ACCEPTED, Json(list)))
}

/// List candidates exchanged so far.
pub async fn list_candidates(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<CandidateListDto>> {
    let auth_ctx = auth::authenticate(&state, &headers).await?;
    let session_id = parse_session_id(&id)?;
    let _ = service::load_session_for_auth(&state, &auth_ctx, session_id, now_ms()).await?;
    Ok(Json(service::list_candidates(&state, session_id).await?))
}

/// Allocate a relay tag for an approved session.
pub async fn relay(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<RelayAllocation>> {
    let auth_ctx = auth::authenticate(&state, &headers).await?;
    let session_id = parse_session_id(&id)?;
    let _ = service::load_session_for_auth(&state, &auth_ctx, session_id, now_ms()).await?;
    let allocation = service::allocate_relay(&state, session_id, now_ms()).await?;
    Ok(Json(allocation))
}
