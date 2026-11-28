//! Pairing endpoints: issue a six digit code and confirm it.

use crate::auth;
use crate::db::{self, PairingRecord};
use crate::error::{parse_body, ApiError, ApiResult};
use crate::pairing;
use crate::routes::client_addr;
use crate::service::{audit_action, record_audit};
use crate::state::AppState;
use crate::util::{now_ms, secs_to_ms};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use er_core::error::ErrorCode;
use er_core::ids::PairingId;
use er_proto::api::{PairingConfirmRequest, PairingDto, PairingStartRequest};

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
    let device = state
        .db
        .call_domain(move |conn| Ok(db::find_device(conn, device_id)?))
        .await?
        .ok_or_else(|| ApiError::new(ErrorCode::DeviceNotFound, "device does not exist"))?;
    if device.user_id != auth_ctx.user.id {
        return Err(ApiError::new(
            ErrorCode::DeviceNotFound,
            "device does not exist",
        ));
    }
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
    state
        .db
        .call_domain(move |conn| Ok(db::insert_pairing(conn, &stored)?))
        .await?;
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
    let record = state
        .db
        .call_domain(move |conn| Ok(db::find_pairing(conn, pairing_id)?))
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
        let attempts = state
            .db
            .call_domain(move |conn| Ok(db::bump_pairing_attempt(conn, pairing_id)?))
            .await?;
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
    state
        .db
        .call_domain(move |conn| {
            db::confirm_pairing(conn, pairing_id)?;
            db::update_device(conn, record.device_id, None, Some(true))?;
            Ok(())
        })
        .await?;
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
