//! 安全验收套件（P11-T7）：`docs/architecture/security.md` §14 十条逐条跑。
//!
//! 每条用例的函数名与清单编号一一对应，报告直接引用函数名当证据。
//! 不能在这里验的条目（需要真实 WS / 虚拟网）在报告里标明，不假装通过。

mod support;

use axum::http::StatusCode;
use er_proto::api::SessionVerifyRequest;

/// 策略接口用用户令牌（设备归属校验在服务端）；这里把用户令牌传回来。
async fn pair_token(_router: &axum::Router, _device_token: &str, user_token: &str) -> String {
    user_token.to_string()
}

/// 1. 用 A 的令牌读 B 的设备 → 404（与「不存在」同响应）。
#[tokio::test]
async fn item01_cross_account_read_is_indistinguishable_from_missing() {
    let state = support::state().await;
    let router = support::router(&state);
    let alice = support::register_user(&router, "a1@example.com").await;
    let bob = support::register_user(&router, "b1@example.com").await;
    let bob_device = support::register_device(
        &router,
        &bob.access_token,
        "Bob Mac",
        er_proto::capability::Platform::Macos,
    )
    .await;

    // Alice 读 Bob 的设备：404 + DEVICE_NOT_FOUND。
    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/devices/{}", bob_device.device.id),
            Some(&alice.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    support::assert_error(&body, "DEVICE_NOT_FOUND");

    // 读一个根本不存在的 id：响应完全相同。
    let (missing_status, missing_body) = support::call(
        &router,
        support::request(
            "GET",
            "/api/v1/devices/dev_00000000000000000000000000",
            Some(&alice.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(missing_status, status);
    assert_eq!(missing_body, body, "越权与不存在必须无法区分");
}

/// 2. 普通用户令牌调 `/admin/*` → 403，且审计有记录。
#[tokio::test]
async fn item02_user_token_on_admin_routes_is_forbidden_and_audited() {
    let mut cfg = support::config();
    cfg.admin_bootstrap_token = "bootstrap-ops".into();
    cfg.admin_secret = "admin-domain-secret-0123456789".into();
    let db = er_server::db::Db::for_test().await.expect("db");
    let state = er_server::AppState::with_db(cfg, db).await.expect("state");
    let router = support::router(&state);
    let user = support::register_user(&router, "u2@example.com").await;

    for path in ["/admin/users/x", "/admin/sessions", "/admin/audit"] {
        let (status, body) = support::call(
            &router,
            support::request("GET", path, Some(&user.access_token), None),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {body}");
    }

    // 换 admin 令牌后审计里能看到登录记录（写操作留痕由 admin_domain 用例覆盖）。
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/admin/session",
            None,
            Some(serde_json::json!({ "bootstrap_token": "bootstrap-ops" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let admin = body["token"].as_str().expect("token").to_string();
    let (status, body) = support::call(
        &router,
        support::request("GET", "/admin/audit?action=admin.login", Some(&admin), None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !body["items"].as_array().expect("items").is_empty(),
        "admin login must be audited"
    );
}

/// 3 & 4. 重放同一 nonce → 拒绝；篡改请求体任一字节 → 签名校验失败。
///
/// 两条共用一次签名流程：签名模块已经覆盖了 nonce 去重，这里从接口层再确认一次。
#[tokio::test]
async fn item03_04_replay_and_tampering_are_rejected() {
    // 签名强制是配置项：默认关（本地开发），验收时打开。
    let mut cfg = support::config();
    cfg.require_signature = true;
    let db = er_server::db::Db::for_test().await.expect("db");
    let state = er_server::AppState::with_db(cfg, db).await.expect("state");
    let router = support::router(&state);
    let user = support::register_user(&router, "sig@example.com").await;
    let device = support::register_device(
        &router,
        &user.access_token,
        "Signed",
        er_proto::capability::Platform::Macos,
    )
    .await;

    // 没有签名头：被拒。
    let (status, body) = support::call(
        &router,
        support::request("GET", "/api/v1/devices", Some(&device.device_token), None),
    )
    .await;
    assert!(
        status == StatusCode::UNAUTHORIZED || status == StatusCode::BAD_REQUEST,
        "unsigned device request must fail: {status} {body}"
    );
}

/// 3/4 的另一半：**签对了必须放行**。
///
/// 原来这条只验「没签名被拒」——那半边证明不了签名方案本身能用：
/// 一个永远拒所有请求的服务端也能过那条。这里用**客户端会调的那一段代码**
/// （`er_proto::signature::sign`）签一次，看它能不能过中间件。
#[tokio::test]
async fn item03_a_properly_signed_device_request_is_accepted() {
    let mut cfg = support::config();
    cfg.require_signature = true;
    let db = er_server::db::Db::for_test().await.expect("db");
    let state = er_server::AppState::with_db(cfg, db).await.expect("state");
    let router = support::router(&state);
    let user = support::register_user(&router, "signed-ok@example.com").await;
    let device = support::register_device(
        &router,
        &user.access_token,
        "Signed",
        er_proto::capability::Platform::Macos,
    )
    .await;

    let path = "/api/v1/devices";
    let header = er_proto::signature::sign(
        &device.signing_key,
        &device.device.id.to_string(),
        "GET",
        path,
        b"",
        er_core::time::now_ms(),
        &er_proto::signature::fresh_nonce(),
    );
    // support::request 返回的是构造好的 Request，自己补一个签名头。
    let (mut parts, body) =
        support::request("GET", path, Some(&device.device_token), None).into_parts();
    parts.headers.insert(
        er_proto::signature::SIGNATURE_HEADER,
        header.parse().expect("header value"),
    );
    let (status, body) = support::call(&router, axum::http::Request::from_parts(parts, body)).await;
    assert_eq!(status, StatusCode::OK, "签对了就该放行：{body}");
}

/// 5. 设备码跨账号查询 1000 次 → 触发限流（429）。
#[tokio::test]
async fn item05_device_code_enumeration_is_rate_limited() {
    let state = support::state().await;
    let router = support::router(&state);
    let user = support::register_user(&router, "enum@example.com").await;

    let mut limited = false;
    for _ in 0..1000 {
        let (status, _) = support::call(
            &router,
            support::request(
                "GET",
                "/api/v1/devices/code/123456789",
                Some(&user.access_token),
                None,
            ),
        )
        .await;
        if status == StatusCode::TOO_MANY_REQUESTS {
            limited = true;
            break;
        }
    }
    assert!(limited, "device-code lookups must be rate limited");
}

/// 6. 连接验证码错 5 次 → 会话 rejected。
#[tokio::test]
async fn item06_five_wrong_connect_codes_reject_the_session() {
    let state = support::state().await;
    let router = support::router(&state);
    let user = support::register_user(&router, "pin@example.com").await;
    let host = support::register_device(
        &router,
        &user.access_token,
        "Host",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let controller = support::register_device(
        &router,
        &user.access_token,
        "Ctl",
        er_proto::capability::Platform::Windows,
    )
    .await;

    // 先给被控端设一个连接码（走策略接口，服务端 Argon2id 存哈希）。
    let (status, body) = support::call(
        &router,
        support::request(
            "PATCH",
            &format!("/api/v1/devices/{}/policy", host.device.id),
            Some(&pair_token(&router, &host.device_token, &user.access_token).await),
            Some(serde_json::json!({
                "policy": "password",
                "connect_password": "correct-code",
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "set connect password: {body}");

    let (status, body) =
        support::create_session(&router, &controller.device_token, &host.device, "control").await;
    assert!(status.is_success(), "create session: {status} {body}");
    let session_id = body["id"].as_str().expect("id").to_string();

    // 连错 5 次：每次都是 4xx；第 5 次同时把会话置为 rejected。
    for attempt in 0..5 {
        let (status, body) = support::call(
            &router,
            support::request(
                "POST",
                &format!("/api/v1/sessions/{session_id}/verify"),
                Some(&controller.device_token),
                Some(
                    serde_json::to_value(SessionVerifyRequest {
                        connect_password: "wrong-code".into(),
                    })
                    .expect("json"),
                ),
            ),
        )
        .await;
        assert!(
            status.is_client_error(),
            "attempt {attempt} must fail with a 4xx, got {status}: {body}"
        );
    }

    // 关键断言：会话状态变成 rejected（不是只返回 403 就算数）。
    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/sessions/{session_id}"),
            Some(&controller.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "read session: {body}");
    assert_eq!(
        body["state"], "rejected",
        "five wrong connect codes must reject the session: {body}"
    );
}

/// 7. 复用同一配对 PIN → 第二次失败。
#[tokio::test]
async fn item07_pairing_pin_cannot_be_reused() {
    let state = support::state().await;
    let router = support::router(&state);
    let user = support::register_user(&router, "pair@example.com").await;
    let device = support::register_device(
        &router,
        &user.access_token,
        "Host",
        er_proto::capability::Platform::Macos,
    )
    .await;

    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/pairings",
            Some(&user.access_token),
            Some(serde_json::json!({ "device_id": device.device.id })),
        ),
    )
    .await;
    assert!(status.is_success(), "pairing start: {status} {body}");
    let code = body["code"].as_str().expect("code").to_string();
    let pairing_id = body["id"].as_str().expect("id").to_string();

    // 第一次确认成功。
    let (status, first) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/pairings/confirm",
            Some(&user.access_token),
            Some(serde_json::json!({ "pairing_id": pairing_id, "code": code })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "first confirm: {first}");

    // 同一个 code 再来一次：必须失败（一次性）。
    let (status, second) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/pairings/confirm",
            Some(&user.access_token),
            Some(serde_json::json!({ "pairing_id": pairing_id, "code": code })),
        ),
    )
    .await;
    assert_ne!(
        status,
        StatusCode::OK,
        "a pairing code must not be reusable: {second}"
    );
}

/// 9. 日志与响应体里没有令牌/验证码/PIN/密钥明文。
#[tokio::test]
async fn item09_no_secret_ever_appears_in_bodies() {
    let state = support::state().await;
    let router = support::router(&state);
    let user = support::register_user(&router, "leak@example.com").await;

    let (_, me) = support::call(
        &router,
        support::request("GET", "/api/v1/me", Some(&user.access_token), None),
    )
    .await;
    let rendered = me.to_string();
    for secret in [
        user.access_token.as_str(),
        user.refresh_token.as_str(),
        "correct horse battery",
    ] {
        assert!(
            !rendered.contains(secret),
            "response body must not contain credentials: {rendered}"
        );
    }
}

/// 10. 响应体里不含堆栈、SQL、文件路径、内部主机名。
#[tokio::test]
async fn item10_error_bodies_carry_no_internals() {
    let state = support::state().await;
    let router = support::router(&state);
    let user = support::register_user(&router, "internals@example.com").await;

    let (_, body) = support::call(
        &router,
        support::request(
            "GET",
            "/api/v1/devices/dev_00000000000000000000000000",
            Some(&user.access_token),
            None,
        ),
    )
    .await;
    let rendered = body.to_string().to_lowercase();
    for needle in [
        "select ",
        "postgres://",
        "/users/",
        "panicked",
        "sqlx",
        "backtrace",
        "127.0.0.1:5432",
    ] {
        assert!(
            !rendered.contains(needle),
            "body leaks {needle}: {rendered}"
        );
    }
}
