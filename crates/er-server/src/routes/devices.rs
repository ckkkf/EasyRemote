//! Device registration and management.

use crate::auth::{self, AuthContext};
use crate::db::{self, DeviceRecord};
use crate::error::{parse_body, ApiError, ApiResult};
use crate::routes::{client_addr, parse_device_id};
use crate::service::{audit_action, device_dto, record_audit};
use crate::state::AppState;
use crate::util::{decode_public_key, now_ms, sha256_hex};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use er_core::error::ErrorCode;
use er_core::ids::DeviceId;
use er_proto::api::{
    DeviceDto, DeviceRegisterRequest, DeviceRegisterResponse, DeviceUpdateRequest,
};

async fn authenticate(state: &AppState, headers: &HeaderMap) -> ApiResult<AuthContext> {
    Ok(auth::authenticate(state, headers).await?)
}

async fn owned_device(
    state: &AppState,
    auth_ctx: &AuthContext,
    device_id: DeviceId,
) -> ApiResult<DeviceRecord> {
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
    Ok(device)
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
    let public_key = decode_public_key(&request.public_key)?;
    let fingerprint = sha256_hex(&public_key)[..16].to_string();
    let capabilities_json = serde_json::to_string(&request.capabilities)?;
    let platform = request.capabilities.platform.as_str().to_string();
    let os_version = if request.os_version.trim().is_empty() {
        request.capabilities.os_version.clone()
    } else {
        request.os_version.clone()
    };
    let (device_token, token_hash) = auth::generate_device_token();
    let now = now_ms();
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
        trusted: false,
        revoked: false,
        last_seen: now,
        created_at: now,
    };
    let id = record.id;
    let stored = record.clone();
    state
        .db
        .call_domain(move |conn| Ok(db::insert_device(conn, &stored)?))
        .await?;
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
        }),
    ))
}

/// List devices owned by the caller.
pub async fn list(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Vec<DeviceDto>>> {
    let auth_ctx = authenticate(&state, &headers).await?;
    let user_id = auth_ctx.user.id;
    let devices = state
        .db
        .call_domain(move |conn| Ok(db::list_devices(conn, user_id)?))
        .await?;
    let mut out = Vec::with_capacity(devices.len());
    for device in devices {
        out.push(device_dto(&device, state.hub.is_online(device.id))?);
    }
    Ok(Json(out))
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
    Ok(Json(device_dto(&device, state.hub.is_online(device.id))?))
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
    let updated = state
        .db
        .call_domain(move |conn| {
            Ok(db::update_device(
                conn,
                device_id,
                name.as_deref(),
                trusted,
            )?)
        })
        .await?
        .ok_or_else(|| ApiError::new(ErrorCode::DeviceNotFound, "device does not exist"))?;
    Ok(Json(device_dto(&updated, state.hub.is_online(updated.id))?))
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
    state
        .db
        .call_domain(move |conn| Ok(db::revoke_device(conn, device_id, now)?))
        .await?;
    if state.hub.is_online(device_id) {
        let _ = state.hub.send(
            device_id,
            er_proto::control::SignalServerToClient::Kicked {
                reason: "device was revoked".to_string(),
            },
        );
    }
    state.hub.unregister(device_id);
    let reloaded = state
        .db
        .call_domain(move |conn| Ok(db::find_device(conn, device_id)?))
        .await?
        .ok_or_else(|| {
            crate::error::ApiError::from(er_core::error::EasyRemoteError::new(
                er_core::error::ErrorCode::DeviceNotFound,
                "device disappeared while revoking it",
            ))
        })?;
    crate::service::record_audit(
        &state,
        "device.revoke",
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
    state
        .db
        .call_domain(move |conn| Ok(db::delete_device(conn, device_id)?))
        .await?;
    if state.hub.is_online(device_id) {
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
    state.hub.broadcast(auth_ctx.user.id, &presence, None);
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
