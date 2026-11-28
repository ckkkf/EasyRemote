//! Session lifecycle endpoints.

use crate::auth;
use crate::db;
use crate::error::{parse_body, ApiError, ApiResult};
use crate::routes::parse_session_id;
use crate::service;
use crate::state::AppState;
use crate::util::now_ms;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use er_proto::api::{
    CandidateListDto, CandidateSubmitRequest, RelayAllocation, SessionApproveRequest,
    SessionCreateRequest, SessionDenyRequest, SessionDto,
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
    let controller = auth_ctx.require_device()?.clone();
    let request: SessionCreateRequest = parse_body(&body)?;
    if let Some(reason) = request.reason.as_deref() {
        validate_reason(reason)?;
    }
    let dto = service::create_session(&state, &controller, request, now_ms()).await?;
    Ok((StatusCode::CREATED, Json(dto)))
}

/// List sessions visible to the caller.
pub async fn list(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Vec<SessionDto>>> {
    let auth_ctx = auth::authenticate(&state, &headers).await?;
    let user_id = auth_ctx.user.id;
    let records = state
        .db
        .call_domain(move |conn| Ok(db::list_sessions_for_user(conn, user_id)?))
        .await?;
    let now = now_ms();
    let mut out = Vec::with_capacity(records.len());
    for record in records {
        if let Some(device) = &auth_ctx.device {
            if record.host_device_id != device.id && record.controller_device_id != device.id {
                continue;
            }
        }
        out.push(service::session_dto(&record, now)?);
    }
    Ok(Json(out))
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
    let dto = service::approve_session(&state, &host, session_id, request.pin, now_ms()).await?;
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
    let dto = service::deny_session(&state, &host, session_id, &request.reason, now_ms()).await?;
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
    let dto = service::end_session(&state, &device, session_id, &reason, now_ms()).await?;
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
