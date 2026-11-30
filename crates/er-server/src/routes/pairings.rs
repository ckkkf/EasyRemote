//! Pairing endpoints: issue a six digit code and confirm it.

use crate::auth;
use crate::db::{self, PairingRecord};
use crate::error::{parse_body, ApiError, ApiResult};
use crate::pagination;
use crate::pairing;
use crate::routes::client_addr;
use crate::routes::PageParams;
use crate::service::{audit_action, record_audit};
use crate::state::AppState;
use crate::util::{now_ms, secs_to_ms};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use er_core::error::ErrorCode;
use er_core::ids::PairingId;
use er_proto::api::{
    Page, PairingConfirmRequest, PairingDto, PairingStartRequest, PairingSummaryDto,
};

fn to_dto(record: &PairingRecord, code: &str) -> PairingDto {
    PairingDto {
        id: record.id,
        device_id: record.device_id,
        code: code.to_string(),
        created_at: record.created_at,
        expires_at: record.expires_at,
        confirmed: record.confirmed,
    }
}

/// Start a pairing and return the fresh code.
pub async fn start(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<PairingDto>)> {
    let auth_ctx = auth::authenticate(&state, &headers).await?;
    let request: PairingStartRequest = parse_body(&body)?;
    let device_id = request.device_id;
    // 归属写进查询（R4.2）：越权与不存在返回同一个错误，不泄露设备是否存在。
    // 这里只关心「存不存在 + 是不是你的」，设备行本身用不到。
    db::find_device_owned(state.db.pool(), device_id, auth_ctx.user.id)
        .await?
        .ok_or_else(|| ApiError::new(ErrorCode::DeviceNotFound, "device does not exist"))?;
    let code = pairing::generate_code();
    let pairing_id = PairingId::generate();
    let now = now_ms();
    let record = PairingRecord {
        id: pairing_id,
        user_id: auth_ctx.user.id,
        device_id,
        code_hash: pairing::code_hash(state.config.ticket_secret.as_bytes(), pairing_id, &code),
        attempts: 0,
        confirmed: false,
        created_at: now,
        expires_at: now.saturating_add(secs_to_ms(state.config.pairing_ttl)),
    };
    let stored = record.clone();
    db::insert_pairing(state.db.pool(), &stored).await?;
    record_audit(
        &state,
        audit_action::PAIRING_START,
        Some(auth_ctx.user.id),
        auth_ctx.device.as_ref().map(|value| value.id),
        Some(pairing_id.to_string()),
        Some(format!("device={device_id}")),
        client_addr(&headers),
    )
    .await;
    Ok((StatusCode::CREATED, Json(to_dto(&record, &code))))
}

/// Confirm a pairing code and mark the device trusted.
pub async fn confirm(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<PairingDto>> {
    let auth_ctx = auth::authenticate(&state, &headers).await?;
    let request: PairingConfirmRequest = parse_body(&body)?;
    let pairing_id = request.pairing_id;
    let record = db::find_pairing(state.db.pool(), pairing_id)
        .await?
        .ok_or_else(|| ApiError::new(ErrorCode::PairingCodeInvalid, "pairing does not exist"))?;
    if record.user_id != auth_ctx.user.id {
        return Err(ApiError::new(
            ErrorCode::PairingCodeInvalid,
            "pairing does not exist",
        ));
    }
    if record.confirmed {
        return Err(ApiError::new(
            ErrorCode::PairingDenied,
            "pairing was already confirmed",
        ));
    }
    // 纵深防御（G19）：撤销设备时已经清掉配对记录，但万一有并发窗口，
    // 这里再查一次设备状态——已撤销的设备不该还能被配上。
    let device = db::find_device(state.db.pool(), record.device_id)
        .await?
        .ok_or_else(|| ApiError::new(ErrorCode::PairingCodeInvalid, "pairing does not exist"))?;
    if device.revoked {
        return Err(ApiError::new(
            ErrorCode::DeviceRevoked,
            "device was revoked",
        ));
    }
    if pairing::is_expired(record.expires_at, now_ms()) {
        return Err(ApiError::new(
            ErrorCode::PairingExpired,
            "pairing code expired",
        ));
    }
    if record.attempts >= pairing::MAX_PAIRING_ATTEMPTS {
        return Err(ApiError::new(
            ErrorCode::PairingTooManyAttempts,
            "too many pairing attempts; request a new code",
        ));
    }
    if !pairing::verify_code(
        state.config.ticket_secret.as_bytes(),
        pairing_id,
        &request.code,
        &record.code_hash,
    ) {
        let attempts = db::bump_pairing_attempt(state.db.pool(), pairing_id).await?;
        if attempts >= pairing::MAX_PAIRING_ATTEMPTS {
            return Err(ApiError::new(
                ErrorCode::PairingTooManyAttempts,
                "too many pairing attempts; request a new code",
            )
            .with_detail(format!("attempts={attempts}")));
        }
        return Err(
            ApiError::new(ErrorCode::PairingCodeInvalid, "pairing code is incorrect")
                .with_detail(format!("attempts={attempts}")),
        );
    }
    db::confirm_pairing(state.db.pool(), pairing_id).await?;
    db::update_device(state.db.pool(), record.device_id, None, Some(true)).await?;
    let mut confirmed = record.clone();
    confirmed.confirmed = true;
    record_audit(
        &state,
        audit_action::PAIRING_CONFIRM,
        Some(auth_ctx.user.id),
        auth_ctx.device.as_ref().map(|value| value.id),
        Some(pairing_id.to_string()),
        Some(format!("device={}", record.device_id)),
        client_addr(&headers),
    )
    .await;
    Ok(Json(to_dto(&confirmed, &request.code)))
}

/// 把记录转成只读视图：**不含 code**（配对码只在创建时返回一次）。
fn to_summary(record: &PairingRecord) -> PairingSummaryDto {
    PairingSummaryDto {
        id: record.id,
        device_id: record.device_id,
        confirmed: record.confirmed,
        attempts: record.attempts,
        created_at: record.created_at,
        expires_at: record.expires_at,
    }
}

/// 列出本账号的配对记录（G34）。
///
/// 只按 `user_id` 过滤（R4.2），按 `(created_at, id)` 倒序游标分页（R8.2）。
pub async fn list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<PageParams>,
) -> ApiResult<Json<Page<PairingSummaryDto>>> {
    let auth_ctx = auth::authenticate(&state, &headers).await?;
    let limit = pagination::limit_or_default(params.limit)?;
    let before = match params.cursor.as_deref() {
        Some(raw) => Some(pagination::decode(raw)?),
        None => None,
    };
    let rows = db::list_pairings_page(
        state.db.pool(),
        auth_ctx.user.id,
        before
            .as_ref()
            .map(|cursor| (cursor.created_at, cursor.id.as_str())),
        limit,
    )
    .await?;
    Ok(Json(Page::from_rows(
        rows.iter().map(to_summary).collect(),
        limit as usize,
        |pairing| pagination::encode(pairing.created_at, &pairing.id.to_string()),
    )))
}

/// 查一条配对记录（G34）。归属写进 SQL：别人的 id 与不存在返回同一个 404。
pub async fn get(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<PairingSummaryDto>> {
    let auth_ctx = auth::authenticate(&state, &headers).await?;
    let pairing_id: PairingId = id
        .parse()
        .map_err(|_| ApiError::new(ErrorCode::RequestInvalid, "pairing id is malformed"))?;
    let record = db::find_pairing_owned(state.db.pool(), pairing_id, auth_ctx.user.id)
        .await?
        .ok_or_else(|| ApiError::new(ErrorCode::RequestInvalid, "配对记录不存在"))?;
    Ok(Json(to_summary(&record)))
}
