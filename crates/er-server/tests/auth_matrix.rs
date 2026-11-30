//! 鉴权矩阵（R4.3）：每个受保护端点在没有令牌时必须拒绝。
//!
//! 为什么值得单独一个文件：新增端点时最容易犯的错就是「忘了加鉴权」，
//! 而这种错**没有任何编译期信号**——端点能跑、测试也能过，只是谁都能调。
//! 这里把公开端点与受保护端点各列一张表，逐一发未认证请求验证。
//!
//! 两张表必须与 `routes/mod.rs` 的分组一致：
//! `scripts/check-auth-matrix.sh` 会检查代码里的每个路径都出现在本文件里。

#[path = "support/mod.rs"]
mod support;

use axum::http::StatusCode;

/// 无需令牌就能访问（公开信息或自带凭据的登录类接口）。
const PUBLIC: &[(&str, &str)] = &[
    ("GET", "/api/v1/healthz"),
    ("GET", "/api/v1/version"),
    ("GET", "/api/v1/update"),
    ("GET", "/api/v1/config"),
    ("GET", "/api/v1/bootstrap"),
    ("GET", "/metrics"),
    // 登录类：凭据在请求体里，不靠 Authorization。
    ("POST", "/api/v1/auth/captcha"),
    ("POST", "/api/v1/auth/register"),
    ("POST", "/api/v1/auth/login"),
    ("POST", "/api/v1/auth/refresh"),
];

/// 必须拒绝未认证请求的端点。路径参数用占位值，鉴权在解析参数之前发生。
const PROTECTED: &[(&str, &str)] = &[
    ("GET", "/api/v1/me"),
    ("PUT", "/api/v1/me/password"),
    ("POST", "/api/v1/auth/logout"),
    ("GET", "/api/v1/audit"),
    ("GET", "/api/v1/client/bootstrap"),
    ("POST", "/api/v1/client/posture"),
    ("POST", "/api/v1/networks/rotate"),
    ("GET", "/api/v1/devices"),
    ("POST", "/api/v1/devices"),
    (
        "GET",
        "/api/v1/devices/dev_00000000000000000000000000000000",
    ),
    (
        "PATCH",
        "/api/v1/devices/dev_00000000000000000000000000000000",
    ),
    (
        "DELETE",
        "/api/v1/devices/dev_00000000000000000000000000000000",
    ),
    ("GET", "/api/v1/devices/code/123456789"),
    (
        "PATCH",
        "/api/v1/devices/dev_00000000000000000000000000000000/policy",
    ),
    (
        "POST",
        "/api/v1/devices/dev_00000000000000000000000000000000/pin",
    ),
    (
        "GET",
        "/api/v1/devices/dev_00000000000000000000000000000000/pin",
    ),
    (
        "POST",
        "/api/v1/devices/dev_00000000000000000000000000000000/revoke",
    ),
    ("GET", "/api/v1/pairings"),
    ("POST", "/api/v1/pairings"),
    (
        "GET",
        "/api/v1/pairings/pair_00000000000000000000000000000000",
    ),
    ("POST", "/api/v1/pairings/confirm"),
    ("GET", "/api/v1/sessions"),
    ("POST", "/api/v1/sessions"),
    (
        "GET",
        "/api/v1/sessions/ses_00000000000000000000000000000000",
    ),
    (
        "POST",
        "/api/v1/sessions/ses_00000000000000000000000000000000/approve",
    ),
    (
        "POST",
        "/api/v1/sessions/ses_00000000000000000000000000000000/verify",
    ),
    (
        "POST",
        "/api/v1/sessions/ses_00000000000000000000000000000000/active",
    ),
    (
        "POST",
        "/api/v1/sessions/ses_00000000000000000000000000000000/deny",
    ),
    (
        "POST",
        "/api/v1/sessions/ses_00000000000000000000000000000000/end",
    ),
    (
        "GET",
        "/api/v1/sessions/ses_00000000000000000000000000000000/connect",
    ),
    (
        "POST",
        "/api/v1/sessions/ses_00000000000000000000000000000000/data-token",
    ),
    (
        "GET",
        "/api/v1/sessions/ses_00000000000000000000000000000000/data-secret",
    ),
    (
        "POST",
        "/api/v1/sessions/ses_00000000000000000000000000000000/path",
    ),
    (
        "GET",
        "/api/v1/sessions/ses_00000000000000000000000000000000/media/stats",
    ),
    (
        "GET",
        "/api/v1/sessions/ses_00000000000000000000000000000000/candidates",
    ),
    (
        "POST",
        "/api/v1/sessions/ses_00000000000000000000000000000000/candidates",
    ),
    (
        "POST",
        "/api/v1/sessions/ses_00000000000000000000000000000000/relay",
    ),
    // 内部运维域：靠 x-er-internal-token，不用 Authorization。
    ("GET", "/internal/network/pending-removals"),
    ("POST", "/internal/network/pending-removals/ack"),
    // 运营域：独立鉴权域，用户/设备令牌一律不认（R4.3）。
    ("GET", "/admin/users/usr_00000000000000000000000000000000"),
    (
        "POST",
        "/admin/users/usr_00000000000000000000000000000000/ban",
    ),
    (
        "POST",
        "/admin/users/usr_00000000000000000000000000000000/unban",
    ),
    (
        "POST",
        "/admin/devices/dev_00000000000000000000000000000000/revoke",
    ),
    ("GET", "/admin/sessions"),
    ("GET", "/admin/audit"),
    ("POST", "/admin/version"),
    ("POST", "/admin/releases"),
    ("POST", "/admin/switches"),
];

#[tokio::test]
async fn every_protected_route_rejects_unauthenticated_requests() {
    let state = support::state().await;
    let router = support::router(&state);
    let mut leaked = Vec::new();
    for (method, path) in PROTECTED {
        let (status, _) = support::call(
            &router,
            support::request(method, path, None, Some(serde_json::json!({}))),
        )
        .await;
        if status != StatusCode::UNAUTHORIZED && status != StatusCode::FORBIDDEN {
            leaked.push(format!("{method} {path} -> {status}"));
        }
    }
    assert!(
        leaked.is_empty(),
        "这些端点没有拒绝未认证请求（R4.3）：\n{}",
        leaked.join("\n")
    );
}

#[tokio::test]
async fn public_routes_do_not_require_a_token() {
    let state = support::state().await;
    let router = support::router(&state);
    let mut broken = Vec::new();
    for (method, path) in PUBLIC {
        let (status, _) = support::call(
            &router,
            support::request(method, path, None, Some(serde_json::json!({}))),
        )
        .await;
        // 参数不合法（400/422）是正常的——这里只关心**不该**是鉴权失败。
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            broken.push(format!("{method} {path} -> {status}"));
        }
    }
    assert!(
        broken.is_empty(),
        "这些公开端点不该要求令牌：\n{}",
        broken.join("\n")
    );
}

/// **凭据在请求体里**的端点：没有 body 时返回 400/422 是合理的（不解析就无从认证），
/// 但必须保证「body 合法 + 凭据错」时给 401/403。
const BODY_AUTH: &[(&str, &str)] = &[("POST", "/api/v1/auth/logout"), ("POST", "/admin/session")];

/// **协议头优先**的端点：WebSocket 升级与媒体桥先校验 `Upgrade` / `Origin`，
/// 再谈身份——普通 HTTP 请求打过去必然是 400，这不泄露任何凭据信息。
/// 它们的鉴权在升级完成后由 `Hello` / `Join` 消息承担（见 ws.rs 与 media_bridge.rs）。
const PROTOCOL_FIRST: &[(&str, &str)] = &[
    ("GET", "/api/v1/ws"),
    (
        "GET",
        "/api/v1/sessions/ses_00000000000000000000000000000000/media",
    ),
];

#[tokio::test]
async fn body_auth_routes_reject_bad_credentials_with_401() {
    let state = support::state().await;
    let router = support::router(&state);
    for (method, path) in BODY_AUTH {
        let (status, _) = support::call(
            &router,
            support::request(
                method,
                path,
                None,
                Some(serde_json::json!({ "bootstrap_token": "wrong", "operator": "x" })),
            ),
        )
        .await;
        assert!(
            status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN,
            "{method} {path} 凭据错误必须被拒（401/403），实际 {status}"
        );
    }
}

#[tokio::test]
async fn protocol_first_routes_reject_plain_http_without_upgrade() {
    let state = support::state().await;
    let router = support::router(&state);
    for (method, path) in PROTOCOL_FIRST {
        let (status, _) = support::call(&router, support::request(method, path, None, None)).await;
        assert!(
            status.is_client_error(),
            "{method} {path} 不是 WebSocket 升级请求，应当是 4xx，实际 {status}"
        );
    }
}
