//! 运营后台接口（P10-T1/T2/T4）。
//!
//! 路由层隔离：这一组路由**只认 admin 令牌**，用户令牌与设备令牌一律 403。
//! 每个写操作都写审计（操作者、对象、结果），且不能反过来调用户域接口。

use crate::admin::{self, AdminClaims};
use crate::db;
use crate::error::{parse_body, ApiError, ApiResult};
use crate::pagination;
use crate::routes::client_addr;
use crate::service::record_audit;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use er_core::error::ErrorCode;
use er_proto::api::{AuditEntryDto, Page};
use serde::Deserialize;

/// 换 admin 令牌的请求体。
#[derive(Debug, Deserialize)]
pub struct AdminSessionRequest {
    pub bootstrap_token: String,
    #[serde(default)]
    pub operator: Option<String>,
}

#[derive(Debug, serde::Serialize)]
pub struct AdminSessionResponse {
    pub token: String,
    pub expires_in: u64,
}

/// 从 Authorization 里取出并校验 admin 令牌。
fn authenticate(state: &AppState, headers: &HeaderMap) -> ApiResult<AdminClaims> {
    let raw = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or_else(|| ApiError::new(ErrorCode::AuthForbidden, "admin token is required"))?;
    Ok(admin::verify(&state.config, raw)?)
}

/// 用引导令牌换短命 admin 令牌。
pub async fn session(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<AdminSessionResponse>> {
    let request: AdminSessionRequest = parse_body(&body)?;
    if !admin::bootstrap_matches(&state.config, &request.bootstrap_token) {
        return Err(ApiError::new(
            ErrorCode::AuthForbidden,
            "invalid bootstrap token",
        ));
    }
    let operator = request
        .operator
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "ops".to_string());
    let token = admin::issue(&state.config, &operator)?;
    record_audit(
        &state,
        crate::service::audit_action::ADMIN_LOGIN,
        None,
        None,
        Some(operator.clone()),
        None,
        client_addr(&headers),
    )
    .await;
    Ok(Json(AdminSessionResponse {
        token,
        expires_in: state.config.admin_token_ttl_secs,
    }))
}

/// 查用户（P10-T2）。
pub async fn user(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    authenticate(&state, &headers)?;
    let user_id: er_core::ids::UserId = id
        .parse()
        .map_err(|_| ApiError::new(ErrorCode::RequestInvalid, "user id is malformed"))?;
    let record = db::find_user_by_id(state.db.pool(), user_id)
        .await?
        .ok_or_else(|| ApiError::new(ErrorCode::DeviceNotFound, "user does not exist"))?;
    Ok(Json(serde_json::json!({
        "id": record.id.to_string(),
        "email": record.email,
        "username": record.username,
        "display_name": record.display_name,
        "status": record.status,
        "created_at": record.created_at,
    })))
}

/// 封禁 / 解封（P10-T2/T4）。
pub async fn set_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, action)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let claims = authenticate(&state, &headers)?;
    let status = match action.as_str() {
        "ban" => "banned",
        "unban" => "active",
        _ => {
            return Err(ApiError::new(
                ErrorCode::RequestInvalid,
                "action must be ban or unban",
            ))
        }
    };
    let user_id: er_core::ids::UserId = id
        .parse()
        .map_err(|_| ApiError::new(ErrorCode::RequestInvalid, "user id is malformed"))?;
    let changed = db::set_user_status(state.db.pool(), user_id, status).await?;
    record_audit(
        &state,
        if status == "banned" {
            crate::service::audit_action::ADMIN_BAN
        } else {
            crate::service::audit_action::ADMIN_UNBAN
        },
        Some(user_id),
        None,
        Some(claims.sub.clone()),
        Some(format!("changed={changed}")),
        client_addr(&headers),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// 强制撤销设备（P10-T2）。
pub async fn revoke_device(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let claims = authenticate(&state, &headers)?;
    let device_id: er_core::ids::DeviceId = id
        .parse()
        .map_err(|_| ApiError::new(ErrorCode::RequestInvalid, "device id is malformed"))?;
    let device = db::find_device(state.db.pool(), device_id)
        .await?
        .ok_or_else(|| ApiError::new(ErrorCode::DeviceNotFound, "device does not exist"))?;
    db::revoke_device(state.db.pool(), device_id, crate::util::now_ms()).await?;
    state.mark_presence(device_id, device.user_id, false).await;
    state.hub.unregister(device_id);
    record_audit(
        &state,
        crate::service::audit_action::ADMIN_DEVICE_REVOKE,
        Some(device.user_id),
        Some(device_id),
        Some(claims.sub),
        None,
        client_addr(&headers),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// 全量会话查询（P10-T2）。
pub async fn sessions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<crate::routes::PageParams>,
) -> ApiResult<Json<Page<er_proto::api::SessionDto>>> {
    authenticate(&state, &headers)?;
    let limit = pagination::limit_or_default(params.limit)?;
    let before = match params.cursor.as_deref() {
        Some(raw) => {
            let cursor = pagination::decode(raw)?;
            Some((cursor.created_at, cursor.id))
        }
        None => None,
    };
    let before_ref = before.as_ref().map(|(at, id)| (*at, id.as_str()));
    let rows = db::list_all_sessions_page(state.db.pool(), before_ref, limit).await?;
    let now = crate::util::now_ms();
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(crate::service::session_dto(&row, now)?);
    }
    Ok(Json(Page::from_rows(items, limit as usize, |session| {
        pagination::encode(session.created_at, &session.id.to_string())
    })))
}

/// 全量审计（P10-T2）：游标分页 + action 过滤。
pub async fn audit(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<crate::routes::audit::AuditQuery>,
) -> ApiResult<Json<Page<AuditEntryDto>>> {
    authenticate(&state, &headers)?;
    let limit = pagination::limit_or_default(params.limit)?;
    let before = match params.cursor.as_deref() {
        Some(raw) => {
            let cursor = pagination::decode(raw)?;
            let id: i64 = cursor
                .id
                .parse()
                .map_err(|_| ApiError::new(ErrorCode::RequestInvalid, "cursor is malformed"))?;
            Some((cursor.created_at, id))
        }
        None => None,
    };
    let rows = db::list_audit_all(state.db.pool(), params.action.as_deref(), before, limit).await?;
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(AuditEntryDto {
            id: row.id.to_string(),
            at: row.at,
            action: row.action,
            target: row.target,
            actor_device_id: row.actor_device_id,
        });
    }
    Ok(Json(Page::from_rows(items, limit as usize, |entry| {
        pagination::encode(entry.at, &entry.id)
    })))
}
