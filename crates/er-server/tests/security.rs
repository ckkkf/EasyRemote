//! 安全用例矩阵（P2-T11）。
//!
//! 一个文件覆盖「越权 / 枚举 / 失效」三类必须长期守住的边界：
//! * 横向越权：别人的设备、别人的会话一律 404（不泄露存在性）；
//! * 设备令牌的作用域：只能看到自己这台设备；
//! * 枚举：账号不存在与口令错误返回同一个码；
//! * 失效：撤销设备、封禁账号后旧令牌立即不可用。

#[path = "support/mod.rs"]
mod support;

use axum::http::StatusCode;
use er_proto::capability::Platform;

async fn get(
    router: &axum::Router,
    path: &str,
    token: Option<&str>,
) -> (StatusCode, serde_json::Value) {
    support::call(router, support::request("GET", path, token, None)).await
}

#[tokio::test]
async fn cross_account_access_is_indistinguishable_from_missing() {
    let state = support::state().await;
    let router = support::router(&state);
    let owner = support::register_user(&router, "owner@example.com").await;
    let intruder = support::register_user(&router, "intruder@example.com").await;
    let device =
        support::register_device(&router, &owner.access_token, "Owner Mac", Platform::Macos).await;

    // 别人的设备：404（不是 403——403 会暴露「这台设备存在」）。
    let (status, body) = get(
        &router,
        &format!("/api/v1/devices/{}", device.device.id),
        Some(&intruder.access_token),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    support::assert_error(&body, "DEVICE_NOT_FOUND");

    // 不存在的设备：同一个码、同一个状态。
    let (status, body) = get(
        &router,
        "/api/v1/devices/dev_00000000000000000000000000",
        Some(&intruder.access_token),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    support::assert_error(&body, "DEVICE_NOT_FOUND");

    // 会话同理。
    let (status, body) = get(
        &router,
        "/api/v1/sessions/ses_00000000000000000000000000",
        Some(&intruder.access_token),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    support::assert_error(&body, "SESSION_NOT_FOUND");
}

#[tokio::test]
async fn device_tokens_only_see_themselves() {
    let state = support::state().await;
    let router = support::router(&state);
    let pair = support::register_user(&router, "scope@example.com").await;
    let first =
        support::register_device(&router, &pair.access_token, "First", Platform::Macos).await;
    let _second =
        support::register_device(&router, &pair.access_token, "Second", Platform::Windows).await;

    // 用户令牌看到两台。
    let (status, body) = get(&router, "/api/v1/devices", Some(&pair.access_token)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"].as_array().unwrap().len(), 2);

    // 设备令牌只看到自己（R4.2：不能用设备令牌枚举同账号其他设备）。
    let (status, body) = get(&router, "/api/v1/devices", Some(&first.device_token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], first.device.id.to_string());
}

#[tokio::test]
async fn unknown_account_and_wrong_password_look_the_same() {
    let state = support::state().await;
    let router = support::router(&state);
    let pair = support::register_user(&router, "enum@example.com").await;
    let _ = pair;

    let (unknown_status, unknown_body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/auth/login",
            None,
            Some(serde_json::json!({ "identifier": "ghost@example.com", "password": "password-123" })),
        ),
    )
    .await;
    let (wrong_status, wrong_body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/auth/login",
            None,
            Some(serde_json::json!({ "identifier": "enum@example.com", "password": "not-the-password" })),
        ),
    )
    .await;

    assert_eq!(unknown_status, wrong_status);
    assert_eq!(unknown_body["error"]["code"], wrong_body["error"]["code"]);
    assert_eq!(
        unknown_body["error"]["message"],
        wrong_body["error"]["message"]
    );
    support::assert_error(&unknown_body, "AUTH_INVALID_CREDENTIALS");
}

#[tokio::test]
async fn revocation_and_ban_kill_existing_tokens() {
    let state = support::state().await;
    let router = support::router(&state);
    let pair = support::register_user(&router, "revoke@example.com").await;
    let device =
        support::register_device(&router, &pair.access_token, "Doomed", Platform::Macos).await;

    // 撤销前可用。
    let (status, _) = get(&router, "/api/v1/me", Some(&device.device_token)).await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/devices/{}/revoke", device.device.id),
            Some(&pair.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // 撤销后同一个令牌立刻失效。
    let (status, body) = get(&router, "/api/v1/me", Some(&device.device_token)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    support::assert_error(&body, "DEVICE_REVOKED");

    // 封禁账号：用户令牌同样立刻失效。
    let (_, me) = get(&router, "/api/v1/me", Some(&pair.access_token)).await;
    let user_id: er_core::ids::UserId = me["id"].as_str().unwrap().parse().unwrap();
    er_server::db::set_user_status(state.db.pool(), user_id, "banned")
        .await
        .expect("ban");
    let (status, body) = get(&router, "/api/v1/me", Some(&pair.access_token)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    support::assert_error(&body, "AUTH_FORBIDDEN");
}

#[tokio::test]
async fn audit_log_is_scoped_to_the_caller() {
    let state = support::state().await;
    let router = support::router(&state);
    let mine = support::register_user(&router, "audit-a@example.com").await;
    let other = support::register_user(&router, "audit-b@example.com").await;
    let _device =
        support::register_device(&router, &mine.access_token, "Audited", Platform::Macos).await;

    let (status, body) = get(&router, "/api/v1/audit", Some(&mine.access_token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let items = body["items"].as_array().expect("items");
    assert!(!items.is_empty(), "registration must leave audit rows");
    assert!(items.iter().all(|item| item["action"].as_str().is_some()));

    // 动作过滤生效。
    let (status, body) = get(
        &router,
        "/api/v1/audit?action=user.register",
        Some(&mine.access_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let items = body["items"].as_array().unwrap();
    assert!(items.iter().all(|item| item["action"] == "user.register"));

    // 别人的流水看不到。
    let (status, body) = get(&router, "/api/v1/audit", Some(&other.access_token)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!body["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["action"] == "device.register"));
}

#[tokio::test]
async fn secrets_never_reach_logs_or_bodies() {
    // 日志脱敏：redact 之后只剩前后缀。
    let token = "erd_abcdefghijklmnopqrstuvwxyz0123456789";
    let masked = er_core::logging::redact(token);
    assert!(!masked.contains("abcdefghijklmnop"), "redacted: {masked}");

    // 错误响应体只有约定字段，且不含令牌原文。
    let state = support::state().await;
    let router = support::router(&state);
    let (status, body) = get(&router, "/api/v1/me", Some(token)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // 错误体是扁平的 ErrorBody{code,er_code,message,detail?,request_id}，不再套一层。
    // `er_code` 是 `ER-xxxx` 编号（客户端按它做文案映射），不含任何内部信息；
    // 除了这五个字段，多一个都算越界。
    let error = body.as_object().expect("error object");
    for key in error.keys() {
        assert!(
            ["code", "er_code", "message", "detail", "request_id"].contains(&key.as_str()),
            "unexpected error field: {key}"
        );
    }
    // 编号必须是 ER-xxxx 形态，不能是别的字符串。
    let er_code = error
        .get("er_code")
        .and_then(|value| value.as_str())
        .expect("er_code must be present");
    assert!(
        er_code.starts_with("ER-") && er_code.len() == 7,
        "unexpected er_code: {er_code}"
    );
    let rendered = body.to_string();
    assert!(
        !rendered.contains("abcdefghijklmnop"),
        "token leaked: {rendered}"
    );
}

#[tokio::test]
async fn error_bodies_carry_no_internals() {
    let state = support::state().await;
    let router = support::router(&state);
    let pair = support::register_user(&router, "shape@example.com").await;
    let (_, body) = get(
        &router,
        "/api/v1/devices/dev_00000000000000000000000000",
        Some(&pair.access_token),
    )
    .await;
    let rendered = body.to_string().to_lowercase();
    for forbidden in [
        "select ",
        "postgres",
        "/users/",
        "panicked",
        "stack backtrace",
    ] {
        assert!(
            !rendered.contains(forbidden),
            "leaked {forbidden}: {rendered}"
        );
    }
}

/// 未知的 `/api/*` 路径必须是 404，**不能落到 SPA 回退**。
///
/// 以前 `console::serve` 是兜底 handler：配了 `web_dir` 就返回 index.html，
/// 没配就返回一段纯文本——两种情况都是 **200**。于是一个拼错端点的请求看起来
/// 「成功了」，用探针也判不出端点存不存在（2026-11-30 冒烟时发现）。
#[tokio::test]
async fn unknown_api_paths_are_404_not_the_console_fallback() {
    let state = support::state().await;
    let router = support::router(&state);

    for path in [
        "/api/v1/nonexistent",
        "/api/v1/devicez",
        "/api/v1/devices/dev_x/nonexistent",
    ] {
        let (status, body) = get(&router, path, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
        support::assert_error(&body, "ROUTE_NOT_FOUND");
    }

    // 根路径仍然由控制台处理（不是 404），否则桌面壳打不开界面。
    let (status, _) = get(&router, "/", None).await;
    assert_ne!(status, StatusCode::NOT_FOUND);
}
