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

/// 测试用 Redis 地址：优先 ER_TEST_REDIS_URL，默认指向 dev compose。
pub fn redis_url() -> String {
    std::env::var("ER_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379".to_string())
}

pub fn config() -> ServerConfig {
    ServerConfig {
        bind: "127.0.0.1:0".into(),
        jwt_secret: "integration-jwt-secret-0123456789".into(),
        ticket_secret: "integration-ticket-secret-0123456789".into(),
        redis_url: redis_url(),
        relay_bind: "127.0.0.1:0".into(),
        relay_enabled: false,
        session_ttl: 600,
        ticket_ttl: 60,
        access_token_ttl: 900,
        refresh_token_ttl: 3_600,
        pairing_ttl: 300,
        require_approval: true,
        // 集成测试默认关验证码与放开限流；专门的安全用例会单独打开。
        // 运行期开关是全局 Redis 键：每个测试用独立名字，避免并行用例互相覆盖。
        unattended_switch: format!(
            "unattended_allowed_{}",
            er_core::ids::Id128::generate()
                .encode()
                .to_ascii_lowercase()
        ),
        captcha_required: false,
        captcha_rate_limit: 10_000,
        login_rate_limit: 10_000,
        login_rate_window_secs: 60,
        relay_allocation_ttl: 60,
        relay_max_kbps: 8_000,
        heartbeat_ms: 15_000,
        log_level: "warn".into(),
        log_json: false,
        ..ServerConfig::default()
    }
}

pub async fn state() -> AppState {
    // 每个测试一个独立 schema，测试之间不共享表（见 Db::for_test）。
    let db = er_server::db::Db::for_test().await.expect("test database");
    AppState::with_db(config(), db).await.expect("state")
}

pub async fn state_with_relay() -> AppState {
    let mut cfg = config();
    cfg.relay_enabled = true;
    let db = er_server::db::Db::for_test().await.expect("test database");
    AppState::with_db(cfg, db).await.expect("state")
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

/// 构造一个待发送的请求（测试需要在发送前加头时用）。
pub fn call_router_request(
    _router: &Router,
    method: &str,
    path: &str,
) -> axum::http::Request<axum::body::Body> {
    request(method, path, None, None)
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
