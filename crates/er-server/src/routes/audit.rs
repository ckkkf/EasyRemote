//! 本人审计流水（P2-T10）。
//!
//! 运营域的全量审计在 P10 的 `/admin/audit` 里做；这里只给「我自己的操作记录」，
//! 用于账号安全自查（谁在什么时候撤销了哪台设备）。

use crate::auth;
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::pagination;
use crate::state::AppState;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::Json;
use er_core::error::ErrorCode;
use er_proto::api::{AuditEntryDto, Page};

/// 审计查询参数：分页 + 可选动作过滤。
#[derive(Debug, Default, serde::Deserialize)]
pub struct AuditQuery {
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub cursor: Option<String>,
    /// 只看某个动作，例如 `device.revoke`。
    #[serde(default)]
    pub action: Option<String>,
}

/// 分页返回调用者本人的审计记录（游标为 `(at, id)`，与列表接口同构）。
pub async fn list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<AuditQuery>,
) -> ApiResult<Json<Page<AuditEntryDto>>> {
    let auth_ctx = auth::authenticate(&state, &headers).await?;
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
    let rows = db::list_audit_page(
        state.db.pool(),
        &auth_ctx.user.id.to_string(),
        params.action.as_deref(),
        before,
        limit,
    )
    .await?;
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
