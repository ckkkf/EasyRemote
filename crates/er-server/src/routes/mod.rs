//! HTTP surface. Every path is versioned under /api/v1.

pub mod admin;
pub mod audit;
pub mod auth;
pub mod console;
pub mod devices;
pub mod internal;
pub mod meta;
pub mod pairings;
pub mod sessions;

use crate::error::{ApiError, ApiResult};

/// 列表接口的公共查询参数（R8.2）。
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct PageParams {
    /// 单页条数；缺省 20，上限 100。
    #[serde(default)]
    pub limit: Option<u32>,
    /// 上一页返回的不透明游标。
    #[serde(default)]
    pub cursor: Option<String>,
}
use crate::state::AppState;
use axum::http::HeaderMap;
use axum::routing::{get, patch, post, put};
use axum::Router;
use er_core::error::ErrorCode;
use er_core::ids::{DeviceId, SessionId};
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::trace::TraceLayer;

/// 设备级守卫：指纹绑定（P2-T7）+ 请求签名（P2-T6）。
///
/// 只对**设备令牌**请求生效；用户令牌与公开接口直接放行。
/// 未知设备令牌不在这里报错，交给 handler 里的 `authenticate` 返回 ER-1003，
/// 避免守卫与鉴权给出两套不一致的错误。
async fn device_guard(
    axum::extract::State(state): axum::extract::State<AppState>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::body::Body;
    use axum::response::IntoResponse;
    use er_core::error::ErrorCode;

    let (parts, body) = request.into_parts();
    // 签名要覆盖请求体，所以先缓冲；上限 1 MiB（R4.4 资源耗尽）。
    let bytes = match axum::body::to_bytes(body, crate::signature::MAX_SIGNED_BODY).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return ApiError::new(ErrorCode::RequestInvalid, "request body is too large")
                .into_response()
        }
    };

    if let Some(token) = crate::auth::bearer_token(&parts.headers) {
        if token.starts_with(crate::auth::DEVICE_TOKEN_PREFIX) {
            let hash = crate::auth::device_token_hash(&token);
            if let Ok(Some(device)) =
                crate::db::find_device_by_token_hash(state.db.pool(), &hash).await
            {
                // 指纹绑定：令牌换机器就失效。
                if state.config.require_fingerprint {
                    let presented = parts
                        .headers
                        .get(crate::signature::FINGERPRINT_HEADER)
                        .and_then(|value| value.to_str().ok());
                    if presented != Some(device.fingerprint.as_str()) {
                        // 令牌本身合法，但换了一台机器：按「无权使用该令牌」处理（403）。
                        return ApiError::new(
                            ErrorCode::AuthForbidden,
                            "device fingerprint does not match this token",
                        )
                        .into_response();
                    }
                }
                // 请求签名：缺失/过期/篡改/重放统一 ER-1011。
                if state.config.require_signature {
                    let Some(raw) = parts
                        .headers
                        .get(crate::signature::SIGNATURE_HEADER)
                        .and_then(|value| value.to_str().ok())
                    else {
                        return ApiError::new(
                            ErrorCode::AuthSignatureInvalid,
                            "this endpoint requires a signed request",
                        )
                        .into_response();
                    };
                    let parsed = match crate::signature::parse_header(raw) {
                        Ok(parsed) => parsed,
                        Err(err) => return ApiError::from(err).into_response(),
                    };
                    if parsed.device_id != device.id.to_string() {
                        return ApiError::new(
                            ErrorCode::AuthSignatureInvalid,
                            "signature was produced for another device",
                        )
                        .into_response();
                    }
                    let Some(key) = device.signing_key.as_deref() else {
                        return ApiError::new(
                            ErrorCode::AuthSignatureInvalid,
                            "this device has no signing key",
                        )
                        .into_response();
                    };
                    if let Err(err) = crate::signature::verify(
                        &state,
                        key,
                        &parsed,
                        parts.method.as_str(),
                        parts.uri.path(),
                        &bytes,
                    )
                    .await
                    {
                        return ApiError::from(err).into_response();
                    }
                }
            }
        }
    }

    let request = axum::extract::Request::from_parts(parts, Body::from(bytes));
    next.run(request).await
}

/// 记录每次响应的状态码，供 `/metrics` 聚合。
async fn record_request(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let response = next.run(request).await;
    crate::metrics::record_status(response.status().as_u16());
    response
}

/// Build the complete router.
/// 组装完整路由。
///
/// 路由按**鉴权级别**分组（R4.3 要求「新增接口时必须显式声明鉴权级别，并在路由表里可见」）：
/// 公开 / 用户 / 设备 / 运营 / 内部，各自一个函数。加接口时先想清楚它属于哪一组，
/// 而不是往一条 100 行的链子上再挂一个 `.route()`。
pub fn app(state: AppState) -> Router {
    let cors = build_cors(&state.config.cors_origins);
    // with_state 会吃掉 state，守卫需要提前克隆一份。
    let guard_state = state.clone();
    Router::new()
        .merge(public_routes())
        .merge(internal_routes())
        .merge(user_routes())
        .merge(admin_routes())
        .merge(device_and_session_routes())
        .fallback(console::serve)
        // 守卫要拿到 AppState，必须挂在 with_state 之前。
        .layer(axum::middleware::from_fn_with_state(
            guard_state,
            device_guard,
        ))
        .with_state(state)
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .layer(axum::middleware::from_fn(record_request))
}

/// 公开接口：不需要令牌（健康、版本、引导、指标）。
fn public_routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/healthz", get(meta::healthz))
        .route("/api/v1/version", get(meta::version))
        .route("/api/v1/update", get(meta::update))
        .route("/api/v1/config", get(meta::config))
        .route("/api/v1/bootstrap", get(meta::bootstrap))
        // Prometheus 抓取点：只暴露计数与探针，不含凭据（R5）。
        .route("/metrics", get(meta::metrics))
}

/// 内部运维接口（P5-T5）：不在 `/api/v1` 下，鉴权靠 `x-er-internal-token`。
fn internal_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/internal/network/pending-removals",
            get(internal::pending_removals),
        )
        .route(
            "/internal/network/pending-removals/ack",
            post(internal::ack_removals),
        )
}

/// 用户域：账号、令牌、本人审计、客户端引导。
fn user_routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/auth/captcha", post(auth::captcha))
        .route("/api/v1/auth/register", post(auth::register))
        .route("/api/v1/auth/login", post(auth::login))
        .route("/api/v1/auth/refresh", post(auth::refresh))
        .route("/api/v1/auth/logout", post(auth::logout))
        .route("/api/v1/me", get(auth::me))
        // 改密（G34）：PUT 语义是幂等的——同一新口令重复提交不会叠加副作用。
        .route("/api/v1/me/password", put(auth::change_password))
        .route("/api/v1/audit", get(audit::list))
        .route("/api/v1/client/bootstrap", get(meta::client_bootstrap))
        .route("/api/v1/client/posture", post(meta::posture))
        .route("/api/v1/networks/rotate", post(meta::rotate))
}

/// 运营域（P10）：独立鉴权，**不复用**用户/设备令牌。
fn admin_routes() -> Router<AppState> {
    Router::new()
        .route("/admin/session", post(admin::session))
        .route("/admin/users/:id", get(admin::user))
        .route("/admin/users/:id/:action", post(admin::set_status))
        .route("/admin/devices/:id/revoke", post(admin::revoke_device))
        .route("/admin/sessions", get(admin::sessions))
        .route("/admin/audit", get(admin::audit))
        .route("/admin/version", post(meta::publish_version))
        .route("/admin/releases", post(meta::publish_release))
        .route("/admin/switches", post(meta::set_switch))
}

/// 设备与会话域：设备令牌或用户令牌，鉴权由 handler 内部按端点判定。
fn device_and_session_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/devices",
            post(devices::register).get(devices::list),
        )
        .route(
            "/api/v1/devices/:id",
            get(devices::get_one)
                .patch(devices::patch)
                .delete(devices::remove),
        )
        .route("/api/v1/devices/code/:code", get(devices::get_by_code))
        .route("/api/v1/devices/:id/policy", patch(devices::patch_policy))
        .route(
            "/api/v1/devices/:id/pin",
            post(devices::upload_pin).get(devices::fetch_pin),
        )
        .route("/api/v1/devices/:id/revoke", post(devices::revoke))
        .route(
            "/api/v1/pairings",
            get(pairings::list).post(pairings::start),
        )
        .route("/api/v1/pairings/:id", get(pairings::get))
        .route("/api/v1/pairings/confirm", post(pairings::confirm))
        .merge(session_routes())
}

/// 会话域：建会话、放行、建连参数、数据通道、候选与媒体桥。
fn session_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/sessions",
            post(sessions::create).get(sessions::list),
        )
        .route("/api/v1/sessions/:id", get(sessions::get_one))
        .route("/api/v1/sessions/:id/approve", post(sessions::approve))
        .route("/api/v1/sessions/:id/verify", post(sessions::verify))
        .route("/api/v1/sessions/:id/active", post(sessions::active))
        .route("/api/v1/sessions/:id/connect", get(sessions::connect))
        .route(
            "/api/v1/sessions/:id/data-token",
            post(sessions::data_token),
        )
        .route(
            "/api/v1/sessions/:id/data-secret",
            get(sessions::data_secret),
        )
        .route("/api/v1/sessions/:id/path", post(sessions::report_path))
        .route("/api/v1/sessions/:id/deny", post(sessions::deny))
        .route("/api/v1/sessions/:id/end", post(sessions::end))
        .route(
            "/api/v1/sessions/:id/candidates",
            get(sessions::list_candidates).post(sessions::submit_candidates),
        )
        .route("/api/v1/sessions/:id/relay", post(sessions::relay))
        // 浏览器主控端用不了 UDP：WebSocket 媒体回退。
        .route(
            "/api/v1/sessions/:id/media",
            get(crate::media_bridge::handler),
        )
        .route(
            "/api/v1/sessions/:id/media/stats",
            get(crate::media_bridge::stats_handler),
        )
        .route("/api/v1/ws", get(crate::ws::handler))
}

fn build_cors(origins: &[String]) -> CorsLayer {
    let mut allowed = Vec::new();
    for origin in origins {
        if let Ok(value) = origin.parse::<axum::http::HeaderValue>() {
            allowed.push(value);
        }
    }
    let layer = CorsLayer::new()
        .allow_methods(tower_http::cors::Any)
        .allow_headers([
            axum::http::header::AUTHORIZATION,
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderName::from_static("x-request-id"),
        ])
        .expose_headers([axum::http::HeaderName::from_static("x-request-id")]);
    if allowed.is_empty() {
        layer
    } else {
        layer.allow_origin(AllowOrigin::list(allowed))
    }
}

/// Extract the peer address from proxy headers, truncated for audit storage.
pub fn client_addr(headers: &HeaderMap) -> Option<String> {
    let direct = headers
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .or_else(|| {
            headers
                .get("x-real-ip")
                .and_then(|value| value.to_str().ok())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        });
    direct.map(|value| value.chars().take(64).collect())
}

/// Parse a device id from a path segment.
pub fn parse_device_id(raw: &str) -> ApiResult<DeviceId> {
    DeviceId::parse_prefixed(raw)
        .map_err(|_| ApiError::new(ErrorCode::DeviceNotFound, "device id is invalid"))
}

/// Parse a session id from a path segment.
pub fn parse_session_id(raw: &str) -> ApiResult<SessionId> {
    SessionId::parse_prefixed(raw)
        .map_err(|_| ApiError::new(ErrorCode::SessionNotFound, "session id is invalid"))
}
