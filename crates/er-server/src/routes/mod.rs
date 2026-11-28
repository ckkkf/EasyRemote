//! HTTP surface. Every path is versioned under /api/v1.

pub mod auth;
pub mod console;
pub mod devices;
pub mod meta;
pub mod pairings;
pub mod sessions;

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::Router;
use er_core::error::ErrorCode;
use er_core::ids::{DeviceId, SessionId};
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::trace::TraceLayer;

/// Build the complete router.
pub fn app(state: AppState) -> Router {
    let cors = build_cors(&state.config.cors_origins);
    Router::new()
        .route("/api/v1/healthz", get(meta::healthz))
        .route("/api/v1/version", get(meta::version))
        .route("/api/v1/config", get(meta::config))
        .route("/api/v1/auth/register", post(auth::register))
        .route("/api/v1/auth/login", post(auth::login))
        .route("/api/v1/auth/refresh", post(auth::refresh))
        .route("/api/v1/auth/logout", post(auth::logout))
        .route("/api/v1/me", get(auth::me))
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
        .route("/api/v1/devices/:id/revoke", post(devices::revoke))
        .route("/api/v1/pairings", post(pairings::start))
        .route("/api/v1/pairings/confirm", post(pairings::confirm))
        .route(
            "/api/v1/sessions",
            post(sessions::create).get(sessions::list),
        )
        .route("/api/v1/sessions/:id", get(sessions::get_one))
        .route("/api/v1/sessions/:id/approve", post(sessions::approve))
        .route("/api/v1/sessions/:id/deny", post(sessions::deny))
        .route("/api/v1/sessions/:id/end", post(sessions::end))
        .route(
            "/api/v1/sessions/:id/candidates",
            get(sessions::list_candidates).post(sessions::submit_candidates),
        )
        .route("/api/v1/sessions/:id/relay", post(sessions::relay))
        // Browser controllers cannot use UDP: the WebSocket media fallback.
        .route(
            "/api/v1/sessions/:id/media",
            get(crate::media_bridge::handler),
        )
        .route(
            "/api/v1/sessions/:id/media/stats",
            get(crate::media_bridge::stats_handler),
        )
        .route("/api/v1/ws", get(crate::ws::handler))
        .fallback(console::serve)
        .with_state(state)
        .layer(cors)
        .layer(TraceLayer::new_for_http())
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
