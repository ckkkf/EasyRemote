//! Static hosting for the built web console.
//!
//! Serving the console from the control plane keeps everything same-origin: the
//! browser talks to `/api/v1` and opens `/api/v1/ws` without CORS preflights or
//! a second port. The desktop shell simply points a WebView at this origin.
//!
//! Path handling rules:
//! * only files inside the configured directory are served (no traversal),
//! * unknown paths fall back to `index.html` so client-side routes work,
//! * when no directory is configured the fallback returns a short instruction
//!   instead of a bare 404.

use crate::state::AppState;
use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use std::path::{Component, Path, PathBuf};

const INDEX: &str = "index.html";

const NOT_CONFIGURED: &str = "EasyRemote control plane is running.\n\
The web console is not bundled with this server build.\n\
Start it with \"--config <file>\" where the file sets \"web_dir\" to the built console directory (apps/web/dist),\n\
or use the desktop app, which serves the console itself.\n";

pub async fn serve(State(state): State<AppState>, uri: Uri) -> Response {
    // **`/api/*` 不走 SPA 回退**：以前一个拼错端点的请求会拿到 200 + 一段纯文本
    // （没配 web_dir）或 200 + index.html（配了），于是「这个端点存不存在」用探针
    // 判不出来——2026-11-30 冒烟时用 /api/v1/nonexistent 试出来的。
    // 现在统一 404 + 标准错误体（R6：错误码走 ErrorCode）。
    if uri.path().starts_with("/api/") {
        return crate::error::ApiError::new(
            er_core::error::ErrorCode::RouteNotFound,
            "no such endpoint",
        )
        .into_response();
    }

    let Some(root) = state.config.web_dir.as_ref() else {
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            NOT_CONFIGURED,
        )
            .into_response();
    };

    let relative = sanitize(uri.path());
    let mut file_path = root.join(&relative);
    if file_path.is_dir() {
        file_path = file_path.join(INDEX);
    }
    if !file_path.is_file() {
        // Client-side routing: hand the SPA its entry point.
        file_path = root.join(INDEX);
        if !file_path.is_file() {
            return (StatusCode::NOT_FOUND, "web console not found").into_response();
        }
    }

    match tokio::fs::read(&file_path).await {
        Ok(bytes) => {
            let mime = mime_for(&file_path);
            let mut response = Response::new(Body::from(bytes));
            response
                .headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
            // The console is versioned by the server binary; a short cache keeps
            // reloads snappy without pinning stale assets across upgrades.
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            response
        }
        Err(_) => (StatusCode::NOT_FOUND, "web console not found").into_response(),
    }
}

/// Reject traversal and absolute components.
fn sanitize(path: &str) -> PathBuf {
    let trimmed = path.trim_start_matches('/');
    let mut out = PathBuf::new();
    for component in Path::new(trimmed).components() {
        if let Component::Normal(part) = component {
            out.push(part)
        }
    }
    out
}

fn mime_for(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_strips_traversal_and_roots() {
        assert_eq!(sanitize("/assets/app.js"), PathBuf::from("assets/app.js"));
        assert_eq!(sanitize("/../../etc/passwd"), PathBuf::from("etc/passwd"));
        assert_eq!(sanitize("//a//b"), PathBuf::from("a/b"));
        assert_eq!(sanitize("/"), PathBuf::new());
    }

    #[test]
    fn mime_types_cover_the_bundle() {
        assert!(mime_for(Path::new("index.html")).starts_with("text/html"));
        assert!(mime_for(Path::new("a.js")).starts_with("text/javascript"));
        assert!(mime_for(Path::new("a.css")).starts_with("text/css"));
        assert_eq!(mime_for(Path::new("a.woff2")), "font/woff2");
        assert_eq!(mime_for(Path::new("a.unknown")), "application/octet-stream");
    }
}
