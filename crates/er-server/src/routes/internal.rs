//! 内部运维接口（P5-T5）：给网格控制器（EasyTier relay/ACL）用的最小接口。
//!
//! 鉴权不是用户令牌，而是配置里的 `internal_token`（`x-er-internal-token` 头）：
//! 这条路由不暴露给客户端，也不在 `/api/v1` 命名空间下。
//!
//! 语义：撤销设备时服务端把设备写进 `er:network:pending-removal`；控制器轮询这里拿到
//! 清单，把设备从网络 ACL 移除后再 ack（从集合里删掉）。

use crate::error::{ApiError, ApiResult};
use crate::redis_keys;
use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::Json;
use er_core::error::ErrorCode;

// 线协议定义在 er-proto（G37）：控制面客户端与服务端必须共用同一份，
// 否则字段名差一个字母就是静默解析失败。
pub use er_proto::api::{AckRemovalsRequest, PendingRemovalsDto};

fn check_token(state: &AppState, headers: &HeaderMap) -> ApiResult<()> {
    let expected = state.config.internal_token.trim();
    if expected.is_empty() {
        return Err(ApiError::new(
            ErrorCode::AuthForbidden,
            "the internal endpoint is disabled",
        ));
    }
    let presented = headers
        .get("x-er-internal-token")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !crate::util::constant_time_eq(expected.as_bytes(), presented.as_bytes()) {
        return Err(ApiError::new(
            ErrorCode::AuthForbidden,
            "invalid internal token",
        ));
    }
    Ok(())
}

/// 列出待移出网络的设备（P5-T5）。
pub async fn pending_removals(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<PendingRemovalsDto>> {
    check_token(&state, &headers)?;
    let device_ids = state
        .redis
        .smembers(&redis_keys::network_pending_removal())
        .await?;
    Ok(Json(PendingRemovalsDto { device_ids }))
}

/// 控制器处理完后 ack（从集合里删掉），返回剩余数量。
pub async fn ack_removals(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<PendingRemovalsDto>> {
    // 先校验内部令牌再解析体（同 auth::change_password 的理由）。
    check_token(&state, &headers)?;
    let request: AckRemovalsRequest = crate::error::parse_body(&body)?;
    for device_id in request.device_ids.iter().take(500) {
        let _ = state
            .redis
            .srem(&redis_keys::network_pending_removal(), device_id)
            .await;
    }
    let device_ids = state
        .redis
        .smembers(&redis_keys::network_pending_removal())
        .await?;
    Ok(Json(PendingRemovalsDto { device_ids }))
}
