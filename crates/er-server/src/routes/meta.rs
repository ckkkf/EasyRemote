//! Health, version and runtime configuration endpoints.

use crate::state::AppState;
use axum::extract::State;
use axum::Json;
use er_core::config::{ClipboardConfig, FileConfig};
use er_core::version::{APP_VERSION, PROTOCOL_VERSION};
use er_proto::api::{HealthDto, RuntimeConfigDto, VersionDto};

/// Liveness and database readiness.
pub async fn healthz(State(state): State<AppState>) -> Json<HealthDto> {
    let database = match state.db.ping().await {
        Ok(()) => "ok".to_string(),
        Err(err) => {
            tracing::error!(error = %err, "health check database failure");
            "unavailable".to_string()
        }
    };
    let status = if database == "ok" { "ok" } else { "degraded" };
    Json(HealthDto {
        status: status.to_string(),
        version: APP_VERSION.to_string(),
        uptime_secs: state.uptime_secs(),
        database,
    })
}

/// Version advertisement for clients and auto-update.
pub async fn version() -> Json<VersionDto> {
    Json(VersionDto {
        latest_version: APP_VERSION.to_string(),
        min_supported_version: APP_VERSION.to_string(),
        protocol_version: PROTOCOL_VERSION,
        release_notes_url: "https://example.invalid/easyremote/releases".to_string(),
    })
}

/// Runtime limits the client must respect.
pub async fn config(State(state): State<AppState>) -> Json<RuntimeConfigDto> {
    let clipboard = ClipboardConfig::default();
    let files = FileConfig::default();
    Json(RuntimeConfigDto {
        protocol_version: PROTOCOL_VERSION,
        min_app_version: APP_VERSION.to_string(),
        session_ticket_ttl_secs: state.config.ticket_ttl,
        require_approval: state.config.require_approval,
        relay_enabled: state.config.relay_enabled,
        clipboard_max_bytes: clipboard.max_text_bytes,
        file_chunk_size: files.chunk_size,
        heartbeat_ms: state.config.heartbeat_ms,
    })
}
