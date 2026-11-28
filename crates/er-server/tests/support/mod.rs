//! Shared helpers for the er-server integration tests.
#![allow(dead_code)]

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use er_proto::api::{
    DeviceDto, DeviceRegisterRequest, DeviceRegisterResponse, SessionDto, TokenPair,
};
use er_proto::capability::{Capabilities, Platform};
use er_server::config::ServerConfig;
use er_server::util::{b64url_encode, random_bytes};
use er_server::{app, AppState};
use serde_json::{json, Value};
use tower::ServiceExt;

pub fn config() -> ServerConfig {
    ServerConfig {
        bind: "127.0.0.1:0".into(),
        db_path: ":memory:".into(),
        jwt_secret: "integration-jwt-secret-0123456789".into(),
        ticket_secret: "integration-ticket-secret-0123456789".into(),
        relay_bind: "127.0.0.1:0".into(),
        relay_enabled: false,
        session_ttl: 600,
        ticket_ttl: 60,
        access_token_ttl: 900,
        refresh_token_ttl: 3_600,
        pairing_ttl: 300,
        require_approval: true,
        relay_allocation_ttl: 60,
        relay_max_kbps: 8_000,
        heartbeat_ms: 15_000,
        log_level: "warn".into(),
        log_json: false,
        ..ServerConfig::default()
    }
}

pub async fn state() -> AppState {
    AppState::new(config()).await.expect("state")
}

pub async fn state_with_relay() -> AppState {
    let mut cfg = config();
    cfg.relay_enabled = true;
    AppState::new(cfg).await.expect("state")
}

pub fn router(state: &AppState) -> Router {
    app(state.clone())
}

pub fn request(method: &str, uri: &str, token: Option<&str>, body: Option<Value>) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    match body {
        Some(value) => builder
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&value).unwrap()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    }
}

pub async fn call(router: &Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = router.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 2 * 1024 * 1024)
        .await
        .expect("body");
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, value)
}

pub fn assert_error(value: &Value, expected: &str) {
    assert_eq!(value["code"], expected, "unexpected error body: {value}");
}

pub async fn register_user(router: &Router, email: &str) -> TokenPair {
    let (status, body) = call(
        router,
        request(
            "POST",
            "/api/v1/auth/register",
            None,
            Some(json!({
                "email": email,
                "password": "correct horse battery",
                "display_name": "Integration User"
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "register failed: {body}");
    serde_json::from_value(body).expect("token pair")
}

pub async fn login(router: &Router, email: &str, password: &str) -> (StatusCode, Value) {
    call(
        router,
        request(
            "POST",
            "/api/v1/auth/login",
            None,
            Some(json!({ "email": email, "password": password })),
        ),
    )
    .await
}

pub async fn register_device(
    router: &Router,
    access_token: &str,
    name: &str,
    platform: Platform,
) -> DeviceRegisterResponse {
    let caps = Capabilities::baseline(platform);
    let request_body = DeviceRegisterRequest {
        name: name.into(),
        capabilities: caps,
        public_key: b64url_encode(&random_bytes(32)),
        os_version: "test-1.0".into(),
    };
    let (status, body) = call(
        router,
        request(
            "POST",
            "/api/v1/devices",
            Some(access_token),
            Some(serde_json::to_value(request_body).unwrap()),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "device register failed: {body}"
    );
    serde_json::from_value(body).expect("device register response")
}

pub async fn create_session(
    router: &Router,
    controller_token: &str,
    host: &DeviceDto,
    mode: &str,
) -> (StatusCode, Value) {
    call(
        router,
        request(
            "POST",
            "/api/v1/sessions",
            Some(controller_token),
            Some(json!({
                "target_device_id": host.id,
                "mode": mode,
                "reason": "integration test"
            })),
        ),
    )
    .await
}

pub fn session_from(value: Value) -> SessionDto {
    serde_json::from_value(value).expect("session dto")
}
