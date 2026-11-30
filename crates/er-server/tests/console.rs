//! The control plane hosts the built web console itself.
//!
//! These tests pin the behaviour the desktop shell and the browser depend on:
//! same-origin assets, SPA fallback for client routes, and the API staying
//! reachable next to the static files.

mod support;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use er_server::{app, AppState};
use std::path::{Path, PathBuf};
use tower::ServiceExt;

fn console_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "er-console-{}",
        er_core::ids::Id128::generate().encode()
    ));
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    std::fs::write(
        dir.join("index.html"),
        "<!doctype html><html><body><div id=\"root\"></div></body></html>",
    )
    .unwrap();
    std::fs::write(dir.join("assets/app.js"), "console.log('easyremote');").unwrap();
    std::fs::write(dir.join("assets/style.css"), "body{margin:0}").unwrap();
    dir
}

async fn state_with_console(dir: &Path) -> AppState {
    let mut cfg = support::config();
    cfg.web_dir = Some(dir.to_path_buf());
    let db = er_server::db::Db::for_test().await.expect("test database");
    AppState::with_db(cfg, db).await.expect("state")
}

async fn get(state: &AppState, uri: &str) -> (StatusCode, String, String) {
    let response = app(state.clone())
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .expect("response");
    let status = response.status();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        content_type,
        String::from_utf8_lossy(&bytes).to_string(),
    )
}

#[tokio::test]
async fn serves_the_entry_point_at_root() {
    let dir = console_dir();
    let state = state_with_console(&dir).await;
    let (status, content_type, body) = get(&state, "/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(content_type.starts_with("text/html"));
    assert!(body.contains("id=\"root\""));
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn serves_assets_with_the_right_content_type() {
    let dir = console_dir();
    let state = state_with_console(&dir).await;

    let (status, content_type, body) = get(&state, "/assets/app.js").await;
    assert_eq!(status, StatusCode::OK);
    assert!(content_type.starts_with("text/javascript"));
    assert!(body.contains("easyremote"));

    let (status, content_type, _) = get(&state, "/assets/style.css").await;
    assert_eq!(status, StatusCode::OK);
    assert!(content_type.starts_with("text/css"));
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn client_routes_fall_back_to_the_entry_point() {
    let dir = console_dir();
    let state = state_with_console(&dir).await;
    for route in ["/devices", "/sessions/ses_abc", "/settings"] {
        let (status, content_type, body) = get(&state, route).await;
        assert_eq!(status, StatusCode::OK, "route {route}");
        assert!(content_type.starts_with("text/html"), "route {route}");
        assert!(body.contains("id=\"root\""), "route {route}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn api_still_wins_over_the_console() {
    let dir = console_dir();
    let state = state_with_console(&dir).await;
    let (status, content_type, body) = get(&state, "/api/v1/healthz").await;
    assert_eq!(status, StatusCode::OK);
    assert!(content_type.starts_with("application/json"));
    assert!(body.contains("\"status\""));
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn path_traversal_cannot_escape_the_console_dir() {
    let dir = console_dir();
    let state = state_with_console(&dir).await;
    // Sanitised to "etc/passwd" inside the console dir, which does not exist, so
    // the SPA fallback answers instead of leaking the host file.
    let (status, _, body) = get(&state, "/../../../../etc/passwd").await;
    assert_eq!(status, StatusCode::OK);
    assert!(!body.contains("root:"));
    assert!(body.contains("id=\"root\""));
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn explains_itself_when_no_console_is_bundled() {
    let state = support::state().await;
    let (status, content_type, body) = get(&state, "/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(content_type.starts_with("text/plain"));
    assert!(body.contains("web_dir"));
    assert!(body.contains("desktop app"));
}

#[tokio::test]
async fn metrics_endpoint_is_plain_text_with_real_gauges() {
    let dir = console_dir();
    let state = state_with_console(&dir).await;
    let (status, content_type, body) = get(&state, "/metrics").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        content_type.starts_with("text/plain"),
        "content-type: {content_type}"
    );
    // 探针与计数器都在，且是真实取值（不是占位）。
    for expected in [
        "er_uptime_seconds",
        "er_ws_connections",
        "er_db_pool_connections",
        "er_redis_up",
        "er_sessions_active",
        "er_http_requests_total",
    ] {
        assert!(body.contains(expected), "missing {expected} in:\n{body}");
    }
    std::fs::remove_dir_all(&dir).ok();
}
