//! End-to-end REST flow over the real router and SQLite database.

#[path = "support/mod.rs"]
mod support;

use axum::http::StatusCode;
use er_proto::api::{CandidateDto, SessionState, TokenPair};
use er_server::util::now_ms;
use serde_json::json;

fn candidate(kind: &str, address: &str) -> serde_json::Value {
    json!({
        "kind": kind,
        "address": address,
        "priority": CandidateDto::priority_for(kind),
        "protocol": "udp",
        "related": null
    })
}

#[tokio::test]
async fn auth_health_and_refresh_rotation() {
    let state = support::state().await;
    let router = support::router(&state);

    let (status, body) = support::call(
        &router,
        support::request("GET", "/api/v1/healthz", None, None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");
    assert_eq!(body["database"], "ok");

    let (status, body) = support::call(
        &router,
        support::request("GET", "/api/v1/version", None, None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["protocol_version"], 1);

    let (status, body) = support::call(
        &router,
        support::request("GET", "/api/v1/config", None, None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["require_approval"], true);
    assert_eq!(body["relay_enabled"], false);
    assert_eq!(body["heartbeat_ms"], 15_000);

    let pair = support::register_user(&router, "ada@example.com").await;
    assert!(!pair.access_token.is_empty());
    assert!(pair.refresh_token.starts_with("rt_"));
    assert_eq!(pair.user.email, "ada@example.com");
    assert_eq!(pair.expires_in, 900);

    // Duplicate registration.
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/auth/register",
            None,
            Some(json!({
                "email": "ADA@example.com",
                "password": "correct horse battery",
                "display_name": "Dup"
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    support::assert_error(&body, "AUTH_EMAIL_TAKEN");

    // Weak password.
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/auth/register",
            None,
            Some(json!({
                "email": "weak@example.com",
                "password": "short",
                "display_name": "Weak"
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    support::assert_error(&body, "AUTH_PASSWORD_POLICY");

    // Wrong password.
    let (status, body) = support::login(&router, "ada@example.com", "wrong password").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    support::assert_error(&body, "AUTH_INVALID_CREDENTIALS");

    // Unknown account takes the same path.
    let (status, body) = support::login(&router, "nobody@example.com", "whatever long").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    support::assert_error(&body, "AUTH_INVALID_CREDENTIALS");

    // Missing bearer token on a protected route.
    let (status, body) =
        support::call(&router, support::request("GET", "/api/v1/me", None, None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    support::assert_error(&body, "AUTH_TOKEN_INVALID");

    let (status, body) = support::call(
        &router,
        support::request("GET", "/api/v1/me", Some(&pair.access_token), None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["email"], "ada@example.com");

    // Tampered access token.
    let mut tampered = pair.access_token.clone();
    tampered.push('x');
    let (status, body) = support::call(
        &router,
        support::request("GET", "/api/v1/me", Some(&tampered), None),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    support::assert_error(&body, "AUTH_TOKEN_INVALID");

    // Refresh rotation and replay detection.
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/auth/refresh",
            None,
            Some(json!({ "refresh_token": pair.refresh_token })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let rotated: TokenPair = serde_json::from_value(body).unwrap();
    assert_ne!(rotated.refresh_token, pair.refresh_token);

    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/auth/refresh",
            None,
            Some(json!({ "refresh_token": pair.refresh_token })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    support::assert_error(&body, "AUTH_REFRESH_REUSE");

    // Reuse revoked the whole family, including the newly minted token.
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/auth/refresh",
            None,
            Some(json!({ "refresh_token": rotated.refresh_token })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    support::assert_error(&body, "AUTH_REFRESH_REUSE");

    // Fresh login, then logout with the refresh token.
    let (status, body) = support::login(&router, "ada@example.com", "correct horse battery").await;
    assert_eq!(status, StatusCode::OK);
    let fresh: TokenPair = serde_json::from_value(body).unwrap();
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/auth/logout",
            Some(&fresh.access_token),
            Some(json!({ "refresh_token": fresh.refresh_token })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["revoked"], 1);
    let (status, _body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/auth/refresh",
            None,
            Some(json!({ "refresh_token": fresh.refresh_token })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Empty body is a 400 with an ErrorBody.
    let (status, body) = support::call(
        &router,
        support::request("POST", "/api/v1/auth/login", None, None),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    support::assert_error(&body, "REQUEST_INVALID");
}

#[tokio::test]
async fn device_pairing_and_session_state_machine() {
    let state = support::state().await;
    let router = support::router(&state);
    let pair = support::register_user(&router, "host@example.com").await;
    let access = pair.access_token.clone();

    // Invalid public key is rejected before any row is written.
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/devices",
            Some(&access),
            Some(json!({
                "name": "Broken",
                "capabilities": er_proto::capability::Capabilities::baseline(
                    er_proto::capability::Platform::Macos
                ),
                "public_key": "AAAA",
                "os_version": "1"
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    support::assert_error(&body, "DEVICE_KEY_MISMATCH");

    let host = support::register_device(
        &router,
        &access,
        "Mac Studio",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let controller = support::register_device(
        &router,
        &access,
        "Pixel",
        er_proto::capability::Platform::Android,
    )
    .await;
    assert!(host.device_token.starts_with("erd_"));
    assert!(!host.device.trusted);
    assert_eq!(host.device.fingerprint.len(), 16);
    assert_eq!(host.device.platform, er_proto::capability::Platform::Macos);

    // Device listing and ownership.
    let (status, body) = support::call(
        &router,
        support::request("GET", "/api/v1/devices", Some(&access), None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"].as_array().unwrap().len(), 2);
    assert_eq!(body["has_more"], false);

    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/devices/{}", host.device.id),
            Some(&access),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["name"], "Mac Studio");

    let (status, body) = support::call(
        &router,
        support::request(
            "PATCH",
            &format!("/api/v1/devices/{}", host.device.id),
            Some(&access),
            Some(json!({ "name": "Mac Studio Renamed" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["name"], "Mac Studio Renamed");
    assert_eq!(body["trusted"], false);

    // Another account cannot see or modify the device.
    let stranger = support::register_user(&router, "stranger@example.com").await;
    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/devices/{}", host.device.id),
            Some(&stranger.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    support::assert_error(&body, "DEVICE_NOT_FOUND");

    // Pairing: wrong code, then the correct code marks the device trusted.
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/pairings",
            Some(&access),
            Some(json!({ "device_id": host.device.id })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let pairing_id = body["id"].as_str().unwrap().to_string();
    let code = body["code"].as_str().unwrap().to_string();
    assert_eq!(code.len(), 6);
    let created = body["created_at"].as_i64().unwrap();
    let expires = body["expires_at"].as_i64().unwrap();
    assert_eq!(expires - created, 300_000);

    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/pairings/confirm",
            Some(&access),
            Some(json!({ "pairing_id": pairing_id, "code": "000000" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    support::assert_error(&body, "PAIRING_CODE_INVALID");

    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/pairings/confirm",
            Some(&access),
            Some(json!({ "pairing_id": pairing_id, "code": code })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "confirm failed: {body}");
    assert_eq!(body["confirmed"], true);

    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/devices/{}", host.device.id),
            Some(&access),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["trusted"], true);

    // A fresh pairing locks out after five wrong attempts.
    let (_, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/pairings",
            Some(&access),
            Some(json!({ "device_id": controller.device.id })),
        ),
    )
    .await;
    let locked_id = body["id"].as_str().unwrap().to_string();
    let mut last_status = StatusCode::OK;
    for _ in 0..5 {
        let (status, _) = support::call(
            &router,
            support::request(
                "POST",
                "/api/v1/pairings/confirm",
                Some(&access),
                Some(json!({ "pairing_id": locked_id, "code": "111111" })),
            ),
        )
        .await;
        last_status = status;
    }
    assert_eq!(last_status, StatusCode::TOO_MANY_REQUESTS);

    // Session creation requires a device-scoped token.
    let (status, body) = support::create_session(&router, &access, &host.device, "control").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    support::assert_error(&body, "AUTH_FORBIDDEN");

    let (status, body) =
        support::create_session(&router, &controller.device_token, &host.device, "control").await;
    assert_eq!(status, StatusCode::CREATED, "create failed: {body}");
    let session = support::session_from(body);
    assert_eq!(session.state, SessionState::Pending);
    assert_eq!(session.host_device_id, host.device.id);
    assert_eq!(session.controller_device_id, controller.device.id);
    assert_eq!(session.controller_name, "Pixel");
    assert!(session.ticket.is_none());
    assert_eq!(session.expires_at - session.created_at, 600_000);
    assert_eq!(
        session.permissions,
        er_proto::capability::SessionPermissions::control()
    );

    // Only the host may approve.
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{}/approve", session.id),
            Some(&controller.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    support::assert_error(&body, "SESSION_PERMISSION_DENIED");

    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{}/approve", session.id),
            Some(&host.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "approve failed: {body}");
    let approved = support::session_from(body.clone());
    assert_eq!(approved.state, SessionState::Approved);
    let ticket = approved.ticket.clone().expect("ticket");
    let decoded =
        er_server::verify_ticket(state.config.ticket_secret.as_bytes(), &ticket, now_ms())
            .expect("ticket verifies");
    assert_eq!(decoded.session_id, session.id);
    assert_eq!(decoded.host_device_id, host.device.id);
    assert_eq!(decoded.controller_device_id, controller.device.id);

    // 重复批准是幂等的（P4-T9）：返回当前状态，不换票、不报错。
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{}/approve", session.id),
            Some(&host.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "idempotent approve: {body}");
    assert_eq!(body["state"], "approved");
    assert!(body["ticket"].as_str().is_some(), "the ticket must survive");

    // Candidates: host one, controller two, merged list is deduplicated.
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{}/candidates", session.id),
            Some(&host.device_token),
            Some(json!({ "candidates": [candidate("host", "192.168.0.5:5000")] })),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::ACCEPTED,
        "candidate submit failed: {body}"
    );
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{}/candidates", session.id),
            Some(&controller.device_token),
            Some(json!({
                "candidates": [
                    candidate("srflx", "203.0.113.9:6000"),
                    candidate("relay", "127.0.0.1:3479")
                ]
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["candidates"].as_array().unwrap().len(), 3);

    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/sessions/{}/candidates", session.id),
            Some(&access),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["candidates"].as_array().unwrap().len(), 3);
    // Host candidates sort first.
    assert_eq!(body["candidates"][0]["kind"], "host");

    // Relay disabled on this instance.
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{}/relay", session.id),
            Some(&host.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    support::assert_error(&body, "NET_RELAY_UNAVAILABLE");

    // Session listing and cross-account access.
    let (status, body) = support::call(
        &router,
        support::request("GET", "/api/v1/sessions", Some(&access), None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/sessions/{}", session.id),
            Some(&stranger.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    support::assert_error(&body, "SESSION_PERMISSION_DENIED");

    // Controller ends the session; ending again is idempotent.
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{}/end", session.id),
            Some(&controller.device_token),
            Some(json!({ "reason": "done" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "end failed: {body}");
    assert_eq!(body["state"], "ended");
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{}/end", session.id),
            Some(&controller.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["state"], "ended");

    // Unknown session id.
    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/sessions/{}", er_core::ids::SessionId::generate()),
            Some(&access),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    support::assert_error(&body, "SESSION_NOT_FOUND");

    // Deleting a device disconnects and removes it.
    let (status, _) = support::call(
        &router,
        support::request(
            "DELETE",
            &format!("/api/v1/devices/{}", controller.device.id),
            Some(&access),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/devices/{}", controller.device.id),
            Some(&access),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    support::assert_error(&body, "DEVICE_NOT_FOUND");
}

#[tokio::test]
async fn relay_allocation_requires_approval_and_is_visible() {
    let state = support::state_with_relay().await;
    let router = support::router(&state);
    let relay = state.relay.clone().expect("relay");
    tokio::spawn(std::sync::Arc::clone(&relay).run());
    let pair = support::register_user(&router, "relay@example.com").await;
    let host = support::register_device(
        &router,
        &pair.access_token,
        "Host",
        er_proto::capability::Platform::Linux,
    )
    .await;
    let controller = support::register_device(
        &router,
        &pair.access_token,
        "Controller",
        er_proto::capability::Platform::Macos,
    )
    .await;

    let (status, body) =
        support::create_session(&router, &controller.device_token, &host.device, "view").await;
    assert_eq!(status, StatusCode::CREATED);
    let session = support::session_from(body);
    assert_eq!(
        session.permissions,
        er_proto::capability::SessionPermissions::view_only()
    );

    // Pending sessions cannot allocate.
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{}/relay", session.id),
            Some(&host.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    support::assert_error(&body, "SESSION_PERMISSION_DENIED");

    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{}/approve", session.id),
            Some(&host.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{}/relay", session.id),
            Some(&controller.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "relay allocation failed: {body}");
    let endpoint = body["endpoint"].as_str().unwrap();
    assert!(endpoint.starts_with("127.0.0.1:"), "{endpoint}");
    assert_eq!(body["max_kbps"], 8_000);
    assert!(body["expires_at"].as_i64().unwrap() > now_ms());
    let token = body["token"].as_str().unwrap();
    assert!(token.starts_with("rly1."));

    let lease = relay.lease_info(session.id, now_ms()).expect("lease");
    er_server::ticket::verify_relay_token(
        state.config.ticket_secret.as_bytes(),
        token,
        lease.tag,
        session.id,
        now_ms(),
    )
    .expect("relay token verifies");

    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/sessions/{}", session.id),
            Some(&pair.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["relay"]["endpoint"], endpoint);

    // Ending the session releases the allocation immediately.
    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{}/end", session.id),
            Some(&controller.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(relay.allocation_count(), 0);
}

#[tokio::test]
async fn auto_approval_requires_an_online_host() {
    let mut cfg = support::config();
    cfg.require_approval = false;
    let db = er_server::db::Db::for_test().await.expect("test database");
    let state = er_server::AppState::with_db(cfg, db).await.expect("state");
    let router = support::router(&state);
    let pair = support::register_user(&router, "auto@example.com").await;
    let host = support::register_device(
        &router,
        &pair.access_token,
        "Host",
        er_proto::capability::Platform::Windows,
    )
    .await;
    let controller = support::register_device(
        &router,
        &pair.access_token,
        "Controller",
        er_proto::capability::Platform::Macos,
    )
    .await;
    // P4-T1 之后「自动放行」只属于 unattended 策略：先打开策略。
    let (status, _) = support::call(
        &router,
        support::request(
            "PATCH",
            &format!("/api/v1/devices/{}/policy", host.device.id),
            Some(&pair.access_token),
            Some(serde_json::json!({ "policy": "unattended", "confirmed_at": er_server::util::now_ms() })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // 无人值守也要被控端在线才放行。
    let (status, body) =
        support::create_session(&router, &controller.device_token, &host.device, "control").await;
    assert_eq!(status, StatusCode::CONFLICT);
    support::assert_error(&body, "DEVICE_OFFLINE");

    state
        .mark_presence(host.device.id, pair.user.id, true)
        .await;
    let (status, body) =
        support::create_session(&router, &controller.device_token, &host.device, "control").await;
    assert_eq!(status, StatusCode::CREATED, "auto approve failed: {body}");
    let approved = support::session_from(body);
    assert_eq!(approved.state, SessionState::Approved);
    let ticket = approved.ticket.as_deref().expect("ticket");
    let decoded = er_server::verify_ticket(state.config.ticket_secret.as_bytes(), ticket, now_ms())
        .expect("ticket verifies");
    assert_eq!(decoded.session_id, approved.id);
    assert_eq!(decoded.host_device_id, host.device.id);
}

#[tokio::test]
async fn both_devices_must_belong_to_the_same_account() {
    let state = support::state().await;
    let router = support::router(&state);
    let owner = support::register_user(&router, "owner@example.com").await;
    let intruder = support::register_user(&router, "intruder@example.com").await;
    let host = support::register_device(
        &router,
        &owner.access_token,
        "Owner Host",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let intruder_device = support::register_device(
        &router,
        &intruder.access_token,
        "Intruder",
        er_proto::capability::Platform::Linux,
    )
    .await;
    let (status, body) = support::create_session(
        &router,
        &intruder_device.device_token,
        &host.device,
        "control",
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    support::assert_error(&body, "SESSION_PERMISSION_DENIED");
    let _ = (host, owner);
}

#[tokio::test]
async fn host_can_deny_a_pending_session() {
    let state = support::state().await;
    let router = support::router(&state);
    let pair = support::register_user(&router, "deny@example.com").await;
    let host = support::register_device(
        &router,
        &pair.access_token,
        "Deny Host",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let controller = support::register_device(
        &router,
        &pair.access_token,
        "Deny Controller",
        er_proto::capability::Platform::Linux,
    )
    .await;
    let (status, body) =
        support::create_session(&router, &controller.device_token, &host.device, "control").await;
    assert_eq!(status, StatusCode::CREATED);
    let session = support::session_from(body);

    // The controller may not reject on behalf of the host.
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{}/deny", session.id),
            Some(&controller.device_token),
            Some(json!({ "reason": "not mine" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    support::assert_error(&body, "SESSION_PERMISSION_DENIED");

    // Empty reason is a bad request.
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{}/deny", session.id),
            Some(&host.device_token),
            Some(json!({ "reason": "   " })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    support::assert_error(&body, "REQUEST_INVALID");

    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{}/deny", session.id),
            Some(&host.device_token),
            Some(json!({ "reason": "not now" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "deny failed: {body}");
    assert_eq!(body["state"], "rejected");
    assert!(body["ticket"].is_null());

    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{}/deny", session.id),
            Some(&host.device_token),
            Some(json!({ "reason": "again" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    support::assert_error(&body, "SESSION_ALREADY_ACTIVE");

    let denied = er_server::db::count_audit(state.db.pool(), "session.deny")
        .await
        .expect("audit count");
    assert_eq!(denied, 1);
}

#[tokio::test]
async fn audit_log_records_security_relevant_actions() {
    let state = support::state().await;
    let router = support::router(&state);
    let pair = support::register_user(&router, "audit@example.com").await;
    let _ = support::login(&router, "audit@example.com", "correct horse battery").await;
    let host = support::register_device(
        &router,
        &pair.access_token,
        "Audit Host",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let controller = support::register_device(
        &router,
        &pair.access_token,
        "Audit Controller",
        er_proto::capability::Platform::Linux,
    )
    .await;
    let (status, body) =
        support::create_session(&router, &controller.device_token, &host.device, "control").await;
    assert_eq!(status, StatusCode::CREATED);
    let session = support::session_from(body);
    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{}/approve", session.id),
            Some(&host.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{}/end", session.id),
            Some(&host.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let actions: Vec<String> = sqlx::query_scalar("SELECT action FROM audit_log ORDER BY id")
        .fetch_all(state.db.pool())
        .await
        .expect("audit rows");
    for expected in [
        "auth.register",
        "auth.login",
        "device.register",
        "session.create",
        "session.approve",
        "session.end",
    ] {
        assert!(
            actions.iter().any(|action| action == expected),
            "missing {expected}: {actions:?}"
        );
    }
    let details: Vec<String> = sqlx::query_scalar("SELECT COALESCE(detail, '') FROM audit_log")
        .fetch_all(state.db.pool())
        .await
        .expect("audit details");
    assert!(
        details
            .iter()
            .all(|detail| !detail.contains(&pair.refresh_token)
                && !detail.contains(&host.device_token)),
        "audit detail leaked a credential"
    );
}

#[tokio::test]
async fn expired_session_is_marked_and_cannot_be_approved() {
    let state = support::state().await;
    let router = support::router(&state);
    let pair = support::register_user(&router, "expiry@example.com").await;
    let host = support::register_device(
        &router,
        &pair.access_token,
        "Expiry Host",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let controller = support::register_device(
        &router,
        &pair.access_token,
        "Expiry Controller",
        er_proto::capability::Platform::Android,
    )
    .await;
    let (status, body) =
        support::create_session(&router, &controller.device_token, &host.device, "view").await;
    assert_eq!(status, StatusCode::CREATED);
    let session = support::session_from(body);

    // Move the persisted deadline into the past; the clock and every code path
    // stay real, only the stored value is edited through SQL.
    let session_text = session.id.to_string();
    sqlx::query("UPDATE sessions SET expires_at = 1 WHERE id = $1")
        .bind(&session_text)
        .execute(state.db.pool())
        .await
        .expect("rewrite expiry");
    let expired = er_server::service::expire_sessions(&state, now_ms())
        .await
        .expect("expiry sweep");
    assert_eq!(expired, 1);

    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/sessions/{}", session.id),
            Some(&pair.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["state"], "expired");

    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{}/approve", session.id),
            Some(&host.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    support::assert_error(&body, "SESSION_ALREADY_ACTIVE");
}

#[tokio::test]
async fn revoking_a_device_keeps_the_row_and_rejects_its_token() {
    let state = support::state().await;
    let router = support::router(&state);
    let pair = support::register_user(&router, "revoke@example.com").await;
    let device = support::register_device(
        &router,
        &pair.access_token,
        "Revoked Host",
        er_proto::capability::Platform::Macos,
    )
    .await;

    // The token works before the revoke.
    let (status, body) = support::call(
        &router,
        support::request("GET", "/api/v1/devices", Some(&device.device_token), None),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "token should work first: {body}");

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
    assert_eq!(status, StatusCode::OK, "revoke failed: {body}");
    assert_eq!(body["revoked"], true);
    assert_eq!(body["online"], false);

    // The device is still listed (the audit trail stays intact) but revoked.
    let (status, body) = support::call(
        &router,
        support::request("GET", "/api/v1/devices", Some(&pair.access_token), None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let devices = body["items"].as_array().expect("device list");
    let found = devices
        .iter()
        .find(|entry| entry["id"] == device.device.id.to_string())
        .expect("revoked device must still be listed");
    assert_eq!(found["revoked"], true);

    // And its token is now refused with the explicit revocation code.
    let (status, body) = support::call(
        &router,
        support::request("GET", "/api/v1/devices", Some(&device.device_token), None),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "revoked token must be refused: {body}"
    );
    support::assert_error(&body, "DEVICE_REVOKED");
}

/// 游标是**不签名**的（客户端可以随便造）：伪造它只能改变「从哪一行开始」，
/// 不能改变「看谁的行」——列表接口的 user_id 过滤必须挡住这一点。
#[tokio::test]
async fn a_forged_cursor_cannot_widen_the_scope_to_another_account() {
    let state = support::state().await;
    let router = support::router(&state);
    let alice = support::register_user(&router, "cursor-alice@example.com").await;
    let bob = support::register_user(&router, "cursor-bob@example.com").await;

    let mut alice_ids = Vec::new();
    for index in 0..2 {
        let device = support::register_device(
            &router,
            &alice.access_token,
            &format!("Alice {index}"),
            er_proto::capability::Platform::Macos,
        )
        .await;
        alice_ids.push(device.device.id.to_string());
    }
    let mut bob_ids = Vec::new();
    for index in 0..2 {
        let device = support::register_device(
            &router,
            &bob.access_token,
            &format!("Bob {index}"),
            er_proto::capability::Platform::Macos,
        )
        .await;
        bob_ids.push(device.device.id.to_string());
    }

    // 造一个指向「很久以后」的游标：如果过滤漏了，Bob 会看到 Alice 的行。
    let forged = er_server::pagination::encode(i64::MAX / 2, &alice_ids[0]);
    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/devices?limit=10&cursor={forged}"),
            Some(&bob.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "forged cursor: {body}");
    let items = body["items"].as_array().expect("items");
    for item in items {
        let id = item["id"].as_str().unwrap_or_default();
        assert!(
            bob_ids.iter().any(|own| own == id),
            "Bob must never see Alice's device {id}"
        );
        assert!(!alice_ids.iter().any(|theirs| theirs == id));
    }

    // 畸形的游标要 400，而不是静默从第一页开始（那会让客户端无限循环）。
    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            "/api/v1/devices?limit=10&cursor=not-base64!!",
            Some(&bob.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    support::assert_error(&body, "REQUEST_INVALID");
}

#[tokio::test]
async fn device_list_is_cursor_paginated() {
    let state = support::state().await;
    let router = support::router(&state);
    let pair = support::register_user(&router, "page@example.com").await;
    for index in 0..3 {
        support::register_device(
            &router,
            &pair.access_token,
            &format!("Device {index}"),
            er_proto::capability::Platform::Macos,
        )
        .await;
    }

    // 第一页：两条 + next_cursor。
    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            "/api/v1/devices?limit=2",
            Some(&pair.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"].as_array().unwrap().len(), 2);
    assert_eq!(body["has_more"], true);
    let cursor = body["next_cursor"].as_str().expect("cursor").to_string();

    // 第二页：剩下一条，到底了。
    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/devices?limit=2&cursor={cursor}"),
            Some(&pair.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    assert_eq!(body["has_more"], false);
    assert!(body["next_cursor"].is_null());

    // 超过单页上限直接拒绝，不静默截断。
    let (status, _) = support::call(
        &router,
        support::request(
            "GET",
            "/api/v1/devices?limit=101",
            Some(&pair.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 坏游标也是 400，而不是偷偷从第一页开始。
    let (status, _) = support::call(
        &router,
        support::request(
            "GET",
            "/api/v1/devices?cursor=not-a-cursor",
            Some(&pair.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn username_login_and_ban_enforcement() {
    let state = support::state().await;
    let router = support::router(&state);

    // 注册时显式指定用户名（大小写会被统一成小写）。
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/auth/register",
            None,
            Some(serde_json::json!({
                "email": "named@example.com",
                "username": "Ada.Dev",
                "password": "password-123",
                "display_name": "Ada",
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "register: {body}");
    let access = body["access_token"].as_str().expect("access").to_string();

    // 用用户名登录（大小写不敏感）。
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/auth/login",
            None,
            Some(serde_json::json!({
                "identifier": "ADA.DEV",
                "password": "password-123",
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "username login: {body}");

    // 重名注册被拒，且给出专用错误码。
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/auth/register",
            None,
            Some(serde_json::json!({
                "email": "other@example.com",
                "username": "ada.dev",
                "password": "password-123",
                "display_name": "Other",
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    support::assert_error(&body, "AUTH_USERNAME_TAKEN");

    // 封禁：登录与既有令牌同时失效。
    let (_, me) = support::call(
        &router,
        support::request("GET", "/api/v1/me", Some(&access), None),
    )
    .await;
    let user_id: er_core::ids::UserId = me["id"].as_str().expect("user id").parse().expect("id");
    er_server::db::set_user_status(state.db.pool(), user_id, "banned")
        .await
        .expect("ban user");

    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/auth/login",
            None,
            Some(serde_json::json!({
                "identifier": "ada.dev",
                "password": "password-123",
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    support::assert_error(&body, "AUTH_FORBIDDEN");

    let (status, body) = support::call(
        &router,
        support::request("GET", "/api/v1/me", Some(&access), None),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    support::assert_error(&body, "AUTH_FORBIDDEN");
}

#[tokio::test]
async fn captcha_is_required_when_enabled() {
    let mut cfg = support::config();
    cfg.captcha_required = true;
    let db = er_server::db::Db::for_test().await.expect("test database");
    let state = er_server::AppState::with_db(cfg, db).await.expect("state");
    let router = support::router(&state);

    // 下发一张：返回 base64 PNG。
    let (status, body) = support::call(
        &router,
        support::request("POST", "/api/v1/auth/captcha", None, None),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "captcha: {body}");
    let captcha_id = body["captcha_id"].as_str().expect("captcha id").to_string();
    let png = body["png_base64"].as_str().expect("png");
    assert!(png.starts_with("iVBOR"), "must be a PNG payload");

    // 不带验证码注册 → 400。
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/auth/register",
            None,
            Some(serde_json::json!({
                "email": "no-captcha@example.com",
                "password": "password-123",
                "display_name": "No Captcha",
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    support::assert_error(&body, "AUTH_CAPTCHA_INVALID");

    // 带错答案注册 → 400，且这张票已被消费。
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/auth/register",
            None,
            Some(serde_json::json!({
                "email": "wrong-captcha@example.com",
                "password": "password-123",
                "display_name": "Wrong",
                "captcha_id": captcha_id,
                "captcha_code": "00000",
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    support::assert_error(&body, "AUTH_CAPTCHA_INVALID");
}

#[tokio::test]
async fn login_rate_limit_returns_429() {
    let mut cfg = support::config();
    cfg.captcha_required = false;
    cfg.login_rate_limit = 3;
    let db = er_server::db::Db::for_test().await.expect("test database");
    let state = er_server::AppState::with_db(cfg, db).await.expect("state");
    let router = support::router(&state);

    let pair = support::register_user(&router, "limited@example.com").await;
    let _ = pair;

    // 用一个独立的转发 IP，避免和同套件其他用例共用计数。
    let forwarded = "203.0.113.77";
    let mut statuses = Vec::new();
    for _ in 0..4 {
        let request = support::request(
            "POST",
            "/api/v1/auth/login",
            None,
            Some(serde_json::json!({
                "identifier": "limited@example.com",
                "password": "wrong-password",
            })),
        );
        let mut request = request;
        request
            .headers_mut()
            .insert("x-forwarded-for", forwarded.parse().expect("header value"));
        let (status, body) = support::call(&router, request).await;
        if status == StatusCode::TOO_MANY_REQUESTS {
            support::assert_error(&body, "AUTH_RATE_LIMITED");
        }
        statuses.push(status);
    }
    assert!(
        statuses.contains(&StatusCode::TOO_MANY_REQUESTS),
        "the 4th attempt must be rate limited: {statuses:?}"
    );
}

/// 构造一个带设备令牌/指纹/可选签名的 GET 请求。
fn signed_get(
    token: &str,
    fingerprint: &str,
    signature: Option<&str>,
) -> axum::http::Request<axum::body::Body> {
    let mut builder = axum::http::Request::builder()
        .method("GET")
        .uri("/api/v1/devices")
        .header("authorization", format!("Bearer {token}"))
        .header("x-er-device-fingerprint", fingerprint);
    if let Some(signature) = signature {
        builder = builder.header("x-er-signature", signature);
    }
    builder.body(axum::body::Body::empty()).expect("request")
}

#[tokio::test]
async fn device_signature_and_fingerprint_are_enforced() {
    let mut cfg = support::config();
    cfg.require_signature = true;
    cfg.require_fingerprint = true;
    let db = er_server::db::Db::for_test().await.expect("test database");
    let state = er_server::AppState::with_db(cfg, db).await.expect("state");
    let router = support::router(&state);

    let pair = support::register_user(&router, "signed@example.com").await;
    let device = support::register_device(
        &router,
        &pair.access_token,
        "Signed Device",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let token = device.device_token.clone();
    let key = device.signing_key.clone();
    let device_id = device.device.id.to_string();
    let fingerprint = device.device.fingerprint.clone();
    assert!(!key.is_empty(), "registration must hand out a signing key");

    // 1) 没有签名 → 401 ER-1011。
    let (status, body) = support::call(&router, signed_get(&token, &fingerprint, None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    support::assert_error(&body, "AUTH_SIGNATURE_INVALID");

    // 2) 正确签名 → 200。
    let ts = er_server::util::now_ms();
    let nonce = "nonce-abc-123";
    let signature =
        er_server::signature::sign(&key, &device_id, "GET", "/api/v1/devices", b"", ts, nonce);
    let (status, body) =
        support::call(&router, signed_get(&token, &fingerprint, Some(&signature))).await;
    assert_eq!(status, StatusCode::OK, "signed request: {body}");

    // 3) 同一个 nonce 重放 → 401（nonce 一次性）。
    let (status, body) =
        support::call(&router, signed_get(&token, &fingerprint, Some(&signature))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    support::assert_error(&body, "AUTH_SIGNATURE_INVALID");

    // 4) 过期时间戳 → 401。
    let stale = er_server::signature::sign(
        &key,
        &device_id,
        "GET",
        "/api/v1/devices",
        b"",
        ts - 120_000,
        "nonce-stale-1",
    );
    let (status, _) = support::call(&router, signed_get(&token, &fingerprint, Some(&stale))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // 5) 指纹不符 → 403 ER-2004（令牌换机器即失效）。
    let (status, body) = support::call(&router, signed_get(&token, "deadbeefdeadbeef", None)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    support::assert_error(&body, "AUTH_FORBIDDEN");

    // 6) 给别的路径签的名拿到这个路径用 → 401（签名覆盖 path）。
    let wrong_path = er_server::signature::sign(
        &key,
        &device_id,
        "GET",
        "/api/v1/me",
        b"",
        er_server::util::now_ms(),
        "nonce-path-1",
    );
    let (status, _) =
        support::call(&router, signed_get(&token, &fingerprint, Some(&wrong_path))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // 7) 签的是 body A、发的是 body B → 401（签名覆盖请求体摘要）。
    let signed_body = br#"{"target_device_id":"dev_aaaaaaaaaaaaaaaaaaaaaaaa"}"#;
    let sent_body = br#"{"target_device_id":"dev_bbbbbbbbbbbbbbbbbbbbbbbb"}"#;
    let body_signature = er_server::signature::sign(
        &key,
        &device_id,
        "POST",
        "/api/v1/sessions",
        signed_body,
        er_server::util::now_ms(),
        "nonce-body-1",
    );
    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/api/v1/sessions")
        .header("authorization", format!("Bearer {token}"))
        .header("x-er-device-fingerprint", &fingerprint)
        .header("x-er-signature", body_signature)
        .header("content-type", "application/json")
        .body(axum::body::Body::from(sent_body.to_vec()))
        .expect("request");
    let (status, _) = support::call(&router, request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// 守卫的另外三条分支：签名冒用别的设备、缺指纹头、超大请求体。
#[tokio::test]
async fn the_guard_rejects_foreign_signatures_and_oversized_bodies() {
    let mut cfg = support::config();
    cfg.require_signature = true;
    cfg.require_fingerprint = true;
    let db = er_server::db::Db::for_test().await.expect("test database");
    let state = er_server::AppState::with_db(cfg, db).await.expect("state");
    let router = support::router(&state);

    let pair = support::register_user(&router, "guard2@example.com").await;
    let device = support::register_device(
        &router,
        &pair.access_token,
        "Guard Device",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let token = device.device_token.clone();
    let key = device.signing_key.clone();
    let fingerprint = device.device.fingerprint.clone();

    // 1) 用本设备的密钥，但签名头里写**别的设备 id** → 401。
    let foreign = er_server::signature::sign(
        &key,
        "dev_ffffffffffffffffffffffff",
        "GET",
        "/api/v1/devices",
        b"",
        er_server::util::now_ms(),
        "nonce-foreign-1",
    );
    let (status, body) =
        support::call(&router, signed_get(&token, &fingerprint, Some(&foreign))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    support::assert_error(&body, "AUTH_SIGNATURE_INVALID");

    // 2) 开了指纹校验但**不带指纹头** → 403（缺失不能当匹配）。
    let good = er_server::signature::sign(
        &key,
        &device.device.id.to_string(),
        "GET",
        "/api/v1/devices",
        b"",
        er_server::util::now_ms(),
        "nonce-nofp-1",
    );
    let request = axum::http::Request::builder()
        .method("GET")
        .uri("/api/v1/devices")
        .header("authorization", format!("Bearer {token}"))
        .header("x-er-signature", good)
        .body(axum::body::Body::empty())
        .expect("request");
    let (status, body) = support::call(&router, request).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    support::assert_error(&body, "AUTH_FORBIDDEN");

    // 3) 请求体超过 1 MiB → 400（R4.4：不能让人把内存打满）。
    let oversized = vec![b'x'; 1024 * 1024 + 1];
    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/api/v1/devices")
        .header("authorization", format!("Bearer {token}"))
        .header("x-er-device-fingerprint", &fingerprint)
        .header("content-type", "application/json")
        .body(axum::body::Body::from(oversized))
        .expect("request");
    let (status, body) = support::call(&router, request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    support::assert_error(&body, "REQUEST_INVALID");
}

#[tokio::test]
async fn bootstrap_advertises_pins_and_version_floor() {
    let mut cfg = support::config();
    cfg.tls_pins = vec!["sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".into()];
    cfg.min_client_version = "1.2.0".into();
    cfg.update_url = Some("https://example.com/update".into());
    let db = er_server::db::Db::for_test().await.expect("test database");
    let state = er_server::AppState::with_db(cfg, db).await.expect("state");
    let router = support::router(&state);

    let (status, body) = support::call(
        &router,
        support::request("GET", "/api/v1/bootstrap", None, None),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "bootstrap: {body}");
    assert_eq!(body["min_client_version"], "1.2.0");
    assert_eq!(
        body["tls_pins"][0],
        "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
    );
    assert_eq!(body["update_url"], "https://example.com/update");
}

#[tokio::test]
async fn outdated_clients_are_rejected_with_426() {
    let mut cfg = support::config();
    cfg.min_client_version = "9.0.0".into();
    let db = er_server::db::Db::for_test().await.expect("test database");
    let state = er_server::AppState::with_db(cfg, db).await.expect("state");
    let router = support::router(&state);

    let pair = support::register_user(&router, "old@example.com").await;
    // 手工注册一台「老版本」设备：app_version 来自 capabilities。
    let mut caps =
        er_proto::capability::Capabilities::baseline(er_proto::capability::Platform::Macos);
    caps.app_version = "0.0.1".into();
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/devices",
            Some(&pair.access_token),
            Some(serde_json::json!({
                "name": "Old Client",
                "capabilities": caps,
                "public_key": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                "os_version": "14.0",
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "register: {body}");
    let token = body["device_token"]
        .as_str()
        .expect("device token")
        .to_string();

    let (status, body) = support::call(
        &router,
        support::request("GET", "/api/v1/me", Some(&token), None),
    )
    .await;
    assert_eq!(status, StatusCode::UPGRADE_REQUIRED, "gate: {body}");
    support::assert_error(&body, "CLIENT_VERSION_TOO_OLD");
}

#[tokio::test]
async fn registration_assigns_device_code_and_virtual_ip() {
    let state = support::state().await;
    let router = support::router(&state);
    let pair = support::register_user(&router, "codes@example.com").await;
    let first = support::register_device(
        &router,
        &pair.access_token,
        "First",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let second = support::register_device(
        &router,
        &pair.access_token,
        "Second",
        er_proto::capability::Platform::Windows,
    )
    .await;

    // 9 位数字设备码，账号内唯一。
    let first_code = first.device.device_code.clone();
    let second_code = second.device.device_code.clone();
    assert_eq!(first_code.len(), 9);
    assert!(first_code.chars().all(|c| c.is_ascii_digit()));
    assert_ne!(first_code, second_code);

    // 虚拟 IP 落在同一 /24、互不相同，默认策略是 approval。
    let first_ip = first.device.virtual_ip.clone().expect("virtual ip");
    let second_ip = second.device.virtual_ip.clone().expect("virtual ip");
    assert_ne!(first_ip, second_ip);
    let (first_prefix, _) = first_ip.rsplit_once('.').expect("ipv4");
    let (second_prefix, _) = second_ip.rsplit_once('.').expect("ipv4");
    assert_eq!(first_prefix, second_prefix, "same account must share a /24");
    assert!(first_prefix.starts_with("10.144."));
    assert_eq!(first.device.policy, "approval");
    assert!(!first.device.unattended);

    // 重新读取时设备码与 IP 不变（固定分配，不是每次生成）。
    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/devices/{}", first.device.id),
            Some(&pair.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["device_code"], first_code);
    assert_eq!(body["virtual_ip"], first_ip);
}

#[tokio::test]
async fn device_code_lookup_is_account_scoped() {
    let state = support::state().await;
    let router = support::router(&state);
    let owner = support::register_user(&router, "code-owner@example.com").await;
    let stranger = support::register_user(&router, "code-stranger@example.com").await;
    let device = support::register_device(
        &router,
        &owner.access_token,
        "Coded",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let code = device.device.device_code.clone();

    // 本账号查得到。
    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/devices/code/{code}"),
            Some(&owner.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "lookup: {body}");
    assert_eq!(body["id"], device.device.id.to_string());

    // 别人的账号：与「不存在的码」完全同一个响应。
    let (cross_status, cross_body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/devices/code/{code}"),
            Some(&stranger.access_token),
            None,
        ),
    )
    .await;
    let (missing_status, missing_body) = support::call(
        &router,
        support::request(
            "GET",
            "/api/v1/devices/code/000000000",
            Some(&stranger.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(cross_status, StatusCode::NOT_FOUND);
    assert_eq!(cross_status, missing_status);
    assert_eq!(cross_body["code"], missing_body["code"]);
    assert_eq!(cross_body["message"], missing_body["message"]);
    support::assert_error(&cross_body, "DEVICE_NOT_FOUND");
}

#[tokio::test]
async fn device_code_lookup_is_rate_limited() {
    let mut cfg = support::config();
    cfg.device_code_lookup_limit = 3;
    let db = er_server::db::Db::for_test().await.expect("test database");
    let state = er_server::AppState::with_db(cfg, db).await.expect("state");
    let router = support::router(&state);
    let pair = support::register_user(&router, "code-limit@example.com").await;

    let mut statuses = Vec::new();
    for _ in 0..4 {
        let (status, _) = support::call(
            &router,
            support::request(
                "GET",
                "/api/v1/devices/code/123456789",
                Some(&pair.access_token),
                None,
            ),
        )
        .await;
        statuses.push(status);
    }
    assert_eq!(statuses[0], StatusCode::NOT_FOUND);
    assert_eq!(
        statuses[3],
        StatusCode::TOO_MANY_REQUESTS,
        "statuses: {statuses:?}"
    );
}

#[tokio::test]
async fn device_policy_switching() {
    let state = support::state().await;
    let router = support::router(&state);
    let pair = support::register_user(&router, "policy@example.com").await;
    let device = support::register_device(
        &router,
        &pair.access_token,
        "Policy",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let path = format!("/api/v1/devices/{}/policy", device.device.id);

    // password 缺少验证码 → 400。
    let (status, body) = support::call(
        &router,
        support::request(
            "PATCH",
            &path,
            Some(&pair.access_token),
            Some(serde_json::json!({ "policy": "password" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // 带验证码 → 200，读回一致。
    let (status, body) = support::call(
        &router,
        support::request(
            "PATCH",
            &path,
            Some(&pair.access_token),
            Some(serde_json::json!({ "policy": "password", "connect_password": "secret-123" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "password policy: {body}");
    assert_eq!(body["policy"], "password");

    // unattended 缺少二次确认 → 400。
    let (status, _) = support::call(
        &router,
        support::request(
            "PATCH",
            &path,
            Some(&pair.access_token),
            Some(serde_json::json!({ "policy": "unattended" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 带「刚刚」的确认时间 → 200，unattended=true。
    let (status, body) = support::call(
        &router,
        support::request(
            "PATCH",
            &path,
            Some(&pair.access_token),
            Some(serde_json::json!({ "policy": "unattended", "confirmed_at": er_server::util::now_ms() })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "unattended: {body}");
    assert_eq!(body["policy"], "unattended");
    assert_eq!(body["unattended"], true);

    // 回到 approval。
    let (status, body) = support::call(
        &router,
        support::request(
            "PATCH",
            &path,
            Some(&pair.access_token),
            Some(serde_json::json!({ "policy": "approval" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["policy"], "approval");
    assert_eq!(body["unattended"], false);
}

#[tokio::test]
async fn unattended_can_be_disabled_by_the_server() {
    let mut cfg = support::config();
    cfg.unattended_allowed = false;
    let db = er_server::db::Db::for_test().await.expect("test database");
    let state = er_server::AppState::with_db(cfg, db).await.expect("state");
    let router = support::router(&state);
    let pair = support::register_user(&router, "no-unattended@example.com").await;
    let device = support::register_device(
        &router,
        &pair.access_token,
        "Locked",
        er_proto::capability::Platform::Macos,
    )
    .await;

    let (status, body) = support::call(
        &router,
        support::request(
            "PATCH",
            &format!("/api/v1/devices/{}/policy", device.device.id),
            Some(&pair.access_token),
            Some(serde_json::json!({ "policy": "unattended", "confirmed_at": er_server::util::now_ms() })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    support::assert_error(&body, "UNATTENDED_DISABLED");
}

#[tokio::test]
async fn unattended_host_is_auto_approved() {
    let mut cfg = support::config();
    cfg.require_approval = false;
    let db = er_server::db::Db::for_test().await.expect("test database");
    let state = er_server::AppState::with_db(cfg, db).await.expect("state");
    let router = support::router(&state);

    let pair = support::register_user(&router, "unattended@example.com").await;
    let host = support::register_device(
        &router,
        &pair.access_token,
        "Host",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let controller = support::register_device(
        &router,
        &pair.access_token,
        "Ctl",
        er_proto::capability::Platform::Windows,
    )
    .await;
    // 无人值守也要求被控端在线：先标记 presence。
    state
        .mark_presence(host.device.id, pair.user.id, true)
        .await;

    // 打开无人值守（带二次确认）。
    let (status, _) = support::call(
        &router,
        support::request(
            "PATCH",
            &format!("/api/v1/devices/{}/policy", host.device.id),
            Some(&pair.access_token),
            Some(serde_json::json!({ "policy": "unattended", "confirmed_at": er_server::util::now_ms() })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // 无需被控端在线/批准，直接 approved 并带票。
    let (status, body) =
        support::create_session(&router, &controller.device_token, &host.device, "control").await;
    assert_eq!(status, StatusCode::CREATED, "unattended create: {body}");
    assert_eq!(body["state"], "approved");
    assert!(
        body["ticket"].as_str().is_some(),
        "auto approval must issue a ticket"
    );
}

// ── 免密默认关（需求 §10 第 6 条） ──────────────────────────────────────
//
// 「默认关」不是靠一个开关，而是三层都默认不同意：
//   ① 全局 `require_approval` 默认 true；
//   ② 设备 `policy` 默认 `approval`；
//   ③ 无人值守还要本地二次确认 + 运行期开关。
// 这条用例钉住「新装的机器、新注册的设备，永远不会被自动放行」。

#[tokio::test]
async fn a_fresh_device_is_never_auto_approved() {
    // 用**默认配置**（不改 require_approval）。
    let state = support::state().await;
    let router = support::router(&state);
    let pair = support::register_user(&router, "fresh-default@example.com").await;
    let host = support::register_device(
        &router,
        &pair.access_token,
        "Host",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let controller = support::register_device(
        &router,
        &pair.access_token,
        "Ctl",
        er_proto::capability::Platform::Windows,
    )
    .await;
    state
        .mark_presence(host.device.id, pair.user.id, true)
        .await;

    let (status, body) =
        support::create_session(&router, &controller.device_token, &host.device, "control").await;
    assert_eq!(status, StatusCode::CREATED, "create: {body}");
    assert_eq!(
        body["state"], "pending",
        "默认配置下必须等人批准，不能自动放行"
    );
    assert!(body["ticket"].is_null(), "没批准就不该发票据");
}

/// 即使设备自己开了免密并做了本地确认，**全局 require_approval 仍然说了算**。
#[tokio::test]
async fn the_global_approval_switch_overrides_a_device_unattended_policy() {
    // 默认配置就是 require_approval = true。
    let state = support::state().await;
    let router = support::router(&state);
    let pair = support::register_user(&router, "override@example.com").await;
    let host = support::register_device(
        &router,
        &pair.access_token,
        "Host",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let controller = support::register_device(
        &router,
        &pair.access_token,
        "Ctl",
        er_proto::capability::Platform::Windows,
    )
    .await;
    state
        .mark_presence(host.device.id, pair.user.id, true)
        .await;

    let (status, _) = support::call(
        &router,
        support::request(
            "PATCH",
            &format!("/api/v1/devices/{}/policy", host.device.id),
            Some(&pair.access_token),
            Some(serde_json::json!({
                "policy": "unattended",
                "confirmed_at": er_server::util::now_ms()
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) =
        support::create_session(&router, &controller.device_token, &host.device, "control").await;
    assert_eq!(status, StatusCode::CREATED, "create: {body}");
    assert_eq!(
        body["state"], "pending",
        "设备自己开免密不能绕过全局 require_approval"
    );
}

#[tokio::test]
async fn password_policy_requires_verify_and_rejects_after_five_failures() {
    let mut cfg = support::config();
    cfg.require_approval = false;
    let db = er_server::db::Db::for_test().await.expect("test database");
    let state = er_server::AppState::with_db(cfg, db).await.expect("state");
    let router = support::router(&state);

    let pair = support::register_user(&router, "password-policy@example.com").await;
    let host = support::register_device(
        &router,
        &pair.access_token,
        "Host",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let controller = support::register_device(
        &router,
        &pair.access_token,
        "Ctl",
        er_proto::capability::Platform::Windows,
    )
    .await;
    state
        .mark_presence(host.device.id, pair.user.id, true)
        .await;

    let (status, _) = support::call(
        &router,
        support::request(
            "PATCH",
            &format!("/api/v1/devices/{}/policy", host.device.id),
            Some(&pair.access_token),
            Some(serde_json::json!({ "policy": "password", "connect_password": "secret-123" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // 建会话 → pending（要验证码）。
    let (status, body) =
        support::create_session(&router, &controller.device_token, &host.device, "control").await;
    assert_eq!(status, StatusCode::CREATED, "create: {body}");
    assert_eq!(body["state"], "pending");
    let session_id = body["id"].as_str().expect("id").to_string();

    // 错密码 5 次，第 6 次会话被判 rejected。
    for attempt in 0..5 {
        let (status, body) = support::call(
            &router,
            support::request(
                "POST",
                &format!("/api/v1/sessions/{session_id}/verify"),
                Some(&controller.device_token),
                Some(serde_json::json!({ "connect_password": format!("wrong-{attempt}") })),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "attempt {attempt}: {body}");
    }
    // 5 次之后会话已被判 rejected：正确密码也救不回来。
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
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "rejected");

    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{session_id}/verify"),
            Some(&controller.device_token),
            Some(serde_json::json!({ "connect_password": "secret-123" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "exhausted: {body}");
    support::assert_error(&body, "SESSION_ALREADY_ACTIVE");
}

#[tokio::test]
async fn password_verify_approves_the_session() {
    let mut cfg = support::config();
    cfg.require_approval = false;
    let db = er_server::db::Db::for_test().await.expect("test database");
    let state = er_server::AppState::with_db(cfg, db).await.expect("state");
    let router = support::router(&state);

    let pair = support::register_user(&router, "verify-ok@example.com").await;
    let host = support::register_device(
        &router,
        &pair.access_token,
        "Host",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let controller = support::register_device(
        &router,
        &pair.access_token,
        "Ctl",
        er_proto::capability::Platform::Windows,
    )
    .await;
    state
        .mark_presence(host.device.id, pair.user.id, true)
        .await;

    support::call(
        &router,
        support::request(
            "PATCH",
            &format!("/api/v1/devices/{}/policy", host.device.id),
            Some(&pair.access_token),
            Some(serde_json::json!({ "policy": "password", "connect_password": "secret-123" })),
        ),
    )
    .await;

    let (_, body) =
        support::create_session(&router, &controller.device_token, &host.device, "control").await;
    let session_id = body["id"].as_str().expect("id").to_string();

    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{session_id}/verify"),
            Some(&controller.device_token),
            Some(serde_json::json!({ "connect_password": "secret-123" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "verify: {body}");
    assert_eq!(body["state"], "approved");
    assert!(body["ticket"].as_str().is_some());
}

#[tokio::test]
async fn activation_needs_both_sides() {
    let state = support::state().await;
    let router = support::router(&state);
    let pair = support::register_user(&router, "activate@example.com").await;
    let host = support::register_device(
        &router,
        &pair.access_token,
        "Host",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let controller = support::register_device(
        &router,
        &pair.access_token,
        "Ctl",
        er_proto::capability::Platform::Windows,
    )
    .await;

    let (_, body) =
        support::create_session(&router, &controller.device_token, &host.device, "control").await;
    let session_id = body["id"].as_str().expect("id").to_string();
    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{session_id}/approve"),
            Some(&host.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // 重复批准是幂等的：不报错、不换票。
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{session_id}/approve"),
            Some(&host.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "approve must be idempotent: {body}");
    assert_eq!(body["state"], "approved");

    // 单边上报：仍是 approved。
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{session_id}/active"),
            Some(&host.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "approved");

    // 两边都到齐 → active。
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{session_id}/active"),
            Some(&controller.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "active");
}

/// 配对码的尝试预算必须真的生效：用完之后**连正确的码也不能用**，
/// 否则「5 次上限」只是个提示，暴力破解照旧。
#[tokio::test]
async fn pairing_attempt_budget_locks_the_code_even_when_correct() {
    let db = er_server::db::Db::for_test().await.expect("test database");
    let state = er_server::AppState::with_db(support::config(), db)
        .await
        .expect("state");
    let router = support::router(&state);
    let pair = support::register_user(&router, "pairing-budget@example.com").await;
    let device = support::register_device(
        &router,
        &pair.access_token,
        "Budget Device",
        er_proto::capability::Platform::Macos,
    )
    .await;

    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/pairings",
            Some(&pair.access_token),
            Some(json!({ "device_id": device.device.id })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let pairing_id = body["id"].as_str().unwrap().to_string();
    let code = body["code"].as_str().unwrap().to_string();

    // 边界是实测出来的：第 1..=4 次报「码不对」，第 5 次直接报「次数用完」。
    // （bump 之后 attempts == MAX_PAIRING_ATTEMPTS，所以第 5 次就锁）
    for attempt in 1..=4 {
        let (status, body) = support::call(
            &router,
            support::request(
                "POST",
                "/api/v1/pairings/confirm",
                Some(&pair.access_token),
                Some(json!({ "pairing_id": pairing_id, "code": "000000" })),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "attempt {attempt}: {body}");
        support::assert_error(&body, "PAIRING_CODE_INVALID");
    }
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/pairings/confirm",
            Some(&pair.access_token),
            Some(json!({ "pairing_id": pairing_id, "code": "000000" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "5th: {body}");
    support::assert_error(&body, "PAIRING_TOO_MANY_ATTEMPTS");

    // 预算用完之后，**正确的码**也必须被拒。
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/pairings/confirm",
            Some(&pair.access_token),
            Some(json!({ "pairing_id": pairing_id, "code": code })),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "the correct code must not work after the budget is spent: {body}"
    );
    support::assert_error(&body, "PAIRING_TOO_MANY_ATTEMPTS");
}

#[tokio::test]
async fn pairing_pin_is_one_shot_and_gates_approval() {
    let state = support::state().await;
    let router = support::router(&state);
    let pair = support::register_user(&router, "pin@example.com").await;
    let host = support::register_device(
        &router,
        &pair.access_token,
        "Host",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let controller = support::register_device(
        &router,
        &pair.access_token,
        "Ctl",
        er_proto::capability::Platform::Windows,
    )
    .await;

    // 被控端上报 PIN（只有它自己能上报）。
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/devices/{}/pin", host.device.id),
            Some(&host.device_token),
            Some(serde_json::json!({ "pin": "123456" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "upload: {body}");
    assert_eq!(body["expires_in"], 120);

    // 别的设备冒充上报 → 403。
    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/devices/{}/pin", host.device.id),
            Some(&controller.device_token),
            Some(serde_json::json!({ "pin": "999999" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 主控端取用一次成功，第二次已焚。
    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/devices/{}/pin", host.device.id),
            Some(&pair.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "fetch: {body}");
    assert_eq!(body["pin"], "123456");
    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/devices/{}/pin", host.device.id),
            Some(&pair.access_token),
            None,
        ),
    )
    .await;
    // 「没有可用 PIN」现在有独立的码（ER-2012 / 404），
    // 不再和「配对码输错」混在一起——客户端据此决定走免密还是提示重输。
    assert_eq!(status, StatusCode::NOT_FOUND);
    support::assert_error(&body, "DEVICE_PIN_MISSING");

    // 建会话后，批准必须带上正确的 PIN。
    let (_, body) =
        support::create_session(&router, &controller.device_token, &host.device, "control").await;
    let session_id = body["id"].as_str().expect("id").to_string();
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{session_id}/approve"),
            Some(&host.device_token),
            Some(serde_json::json!({ "pin": "000000" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "wrong pin: {body}");

    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{session_id}/approve"),
            Some(&host.device_token),
            Some(serde_json::json!({ "pin": "123456" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "right pin: {body}");
    assert_eq!(body["state"], "approved");

    // PIN 使用要留痕（谁、哪台设备、哪次会话）。
    let (_, audit) = support::call(
        &router,
        support::request(
            "GET",
            "/api/v1/audit?action=device.pin.use",
            Some(&pair.access_token),
            None,
        ),
    )
    .await;
    let items = audit["items"].as_array().expect("audit items");
    assert!(
        items.iter().any(|item| item["target"] == session_id),
        "pin usage must be audited: {audit}"
    );
}

#[tokio::test]
async fn connect_params_are_one_shot() {
    let state = support::state().await;
    let router = support::router(&state);
    let pair = support::register_user(&router, "connect@example.com").await;
    let host = support::register_device(
        &router,
        &pair.access_token,
        "Host",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let controller = support::register_device(
        &router,
        &pair.access_token,
        "Ctl",
        er_proto::capability::Platform::Windows,
    )
    .await;

    let (_, body) =
        support::create_session(&router, &controller.device_token, &host.device, "control").await;
    let session_id = body["id"].as_str().expect("id").to_string();
    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{session_id}/approve"),
            Some(&host.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // 主控端取用一次：拿到被控端虚拟 IP 与端口。
    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/sessions/{session_id}/connect"),
            Some(&controller.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "connect: {body}");
    assert_eq!(
        body["host_virtual_ip"],
        host.device.virtual_ip.clone().unwrap()
    );
    assert_eq!(body["gamestream_port"], 47989);
    assert_eq!(body["requires_pin"], false);

    // 第二次取用：已焚，404。
    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/sessions/{session_id}/connect"),
            Some(&controller.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    support::assert_error(&body, "SESSION_NOT_FOUND");
}

#[tokio::test]
async fn client_bootstrap_aggregates_everything() {
    let mut cfg = support::config();
    cfg.easytier_peers = vec!["udp://relay.example.com:11010".into()];
    let db = er_server::db::Db::for_test().await.expect("test database");
    let state = er_server::AppState::with_db(cfg, db).await.expect("state");
    let router = support::router(&state);

    let pair = support::register_user(&router, "bootstrap@example.com").await;
    let device = support::register_device(
        &router,
        &pair.access_token,
        "Boot",
        er_proto::capability::Platform::Macos,
    )
    .await;

    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            "/api/v1/client/bootstrap",
            Some(&pair.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "bootstrap: {body}");
    // 网名与密钥由服务端生成（P5-T1），不再来自配置。
    let network_name = body["network"]["network_name"]
        .as_str()
        .expect("network name");
    assert!(
        network_name.starts_with("er-"),
        "network name: {network_name}"
    );
    assert_eq!(body["network"]["peers"][0], "udp://relay.example.com:11010");
    assert!(
        body["network"]["secret"]
            .as_str()
            .is_some_and(|s| s.len() >= 32),
        "bootstrap must hand out the network secret"
    );
    assert!(body["network"]["cidr"]
        .as_str()
        .unwrap()
        .starts_with("10.144."));
    assert_eq!(body["network"]["mtu"], 1380);
    assert_eq!(body["network"]["version"], 1);
    assert_eq!(body["streaming"]["port"], 47989);
    assert_eq!(body["entitlements"]["plan"], "free");
    assert_eq!(body["features"]["captcha_required"], false);
    // 用户令牌没有「本机虚拟 IP」。
    assert!(body["network"]["virtual_ip"].is_null());

    // 设备令牌带上自己的虚拟 IP。
    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            "/api/v1/client/bootstrap",
            Some(&device.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "device bootstrap: {body}");
    assert_eq!(
        body["network"]["virtual_ip"],
        device.device.virtual_ip.clone().unwrap()
    );
}

#[tokio::test]
async fn network_secret_rotates_and_bumps_the_version() {
    let state = support::state().await;
    let router = support::router(&state);
    let pair = support::register_user(&router, "rotate@example.com").await;

    let (status, first) = support::call(
        &router,
        support::request(
            "GET",
            "/api/v1/client/bootstrap",
            Some(&pair.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let secret_before = first["network"]["secret"]
        .as_str()
        .expect("secret")
        .to_string();
    assert_eq!(first["network"]["version"], 1);

    let (status, rotated) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/networks/rotate",
            Some(&pair.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "rotate: {rotated}");
    assert_eq!(rotated["version"], 2);

    let (status, second) = support::call(
        &router,
        support::request(
            "GET",
            "/api/v1/client/bootstrap",
            Some(&pair.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let secret_after = second["network"]["secret"]
        .as_str()
        .expect("secret")
        .to_string();
    assert_ne!(
        secret_before, secret_after,
        "rotation must change the secret"
    );
    assert_eq!(second["network"]["version"], 2);
    // 网名与网段不随轮换改变。
    assert_eq!(
        first["network"]["network_name"],
        second["network"]["network_name"]
    );
    assert_eq!(first["network"]["cidr"], second["network"]["cidr"]);
}

#[tokio::test]
async fn path_kind_is_reported_once() {
    let state = support::state().await;
    let router = support::router(&state);
    let pair = support::register_user(&router, "path@example.com").await;
    let host = support::register_device(
        &router,
        &pair.access_token,
        "Host",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let controller = support::register_device(
        &router,
        &pair.access_token,
        "Ctl",
        er_proto::capability::Platform::Windows,
    )
    .await;

    let (_, body) =
        support::create_session(&router, &controller.device_token, &host.device, "control").await;
    let session_id = body["id"].as_str().expect("id").to_string();
    support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{session_id}/approve"),
            Some(&host.device_token),
            None,
        ),
    )
    .await;

    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{session_id}/path"),
            Some(&controller.device_token),
            Some(serde_json::json!({ "kind": "relay" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "path: {body}");
    assert_eq!(body["path_kind"], "relay");

    // 后到的不覆盖先到的：直连率统计不能被反复改写。
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{session_id}/path"),
            Some(&host.device_token),
            Some(serde_json::json!({ "kind": "direct" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["path_kind"], "relay");

    // 非法取值直接拒。
    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{session_id}/path"),
            Some(&host.device_token),
            Some(serde_json::json!({ "kind": "carrier-pigeon" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn pending_removals_are_listed_and_acked() {
    let mut cfg = support::config();
    cfg.internal_token = "internal-secret-token".into();
    let db = er_server::db::Db::for_test().await.expect("test database");
    let state = er_server::AppState::with_db(cfg, db).await.expect("state");
    let router = support::router(&state);
    let pair = support::register_user(&router, "acl@example.com").await;
    let device = support::register_device(
        &router,
        &pair.access_token,
        "Doomed",
        er_proto::capability::Platform::Macos,
    )
    .await;

    // 撤销 → 进入待移出集合。
    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/devices/{}/revoke", device.device.id),
            Some(&pair.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // 没有内部令牌 → 403。
    let (status, _) = support::call(
        &router,
        support::request("GET", "/internal/network/pending-removals", None, None),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 带令牌 → 能看到该设备。
    let mut request = support::request("GET", "/internal/network/pending-removals", None, None);
    request.headers_mut().insert(
        "x-er-internal-token",
        "internal-secret-token".parse().unwrap(),
    );
    let (status, body) = support::call(&router, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let listed = body["device_ids"].as_array().expect("ids");
    assert!(listed.iter().any(|id| id == &device.device.id.to_string()));

    // ack 后集合里不再有它。
    let mut request = support::request(
        "POST",
        "/internal/network/pending-removals/ack",
        None,
        Some(serde_json::json!({ "device_ids": [device.device.id.to_string()] })),
    );
    request.headers_mut().insert(
        "x-er-internal-token",
        "internal-secret-token".parse().unwrap(),
    );
    let (status, body) = support::call(&router, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let remaining = body["device_ids"].as_array().unwrap();
    assert!(!remaining
        .iter()
        .any(|id| id == &device.device.id.to_string()));
}

#[tokio::test]
async fn data_token_is_session_scoped() {
    let state = support::state().await;
    let router = support::router(&state);
    let pair = support::register_user(&router, "data@example.com").await;
    let host = support::register_device(
        &router,
        &pair.access_token,
        "Host",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let controller = support::register_device(
        &router,
        &pair.access_token,
        "Ctl",
        er_proto::capability::Platform::Windows,
    )
    .await;
    let stranger = support::register_device(
        &router,
        &pair.access_token,
        "Stranger",
        er_proto::capability::Platform::Macos,
    )
    .await;

    let (_, body) =
        support::create_session(&router, &controller.device_token, &host.device, "control").await;
    let session_id = body["id"].as_str().expect("id").to_string();

    // 未批准的会话不给数据通道（先建后批）。
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{session_id}/data-token"),
            Some(&controller.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "pending: {body}");

    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{session_id}/approve"),
            Some(&host.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // 参与方能拿到令牌与配额。
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{session_id}/data-token"),
            Some(&controller.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "data token: {body}");
    let token = body["token"].as_str().expect("token");
    assert!(token.starts_with("dt1."));
    assert_eq!(body["port"], 47_800);
    assert_eq!(body["max_concurrent_transfers"], 2);
    assert_eq!(body["max_clipboard_bytes"], 524_288);
    assert_eq!(body["max_file_bytes"], 17_179_869_184u64);

    // 非参与方：与会话不存在同一个响应。
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/sessions/{session_id}/data-token"),
            Some(&stranger.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    support::assert_error(&body, "SESSION_NOT_FOUND");

    // 被控端拿到会话级密钥（只有它能取）。
    let (status, secret_body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/sessions/{session_id}/data-secret"),
            Some(&host.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "data secret: {secret_body}");
    let secret = secret_body["secret"].as_str().expect("secret").to_string();

    // 主控端不该拿到密钥。
    let (status, _) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/sessions/{session_id}/data-secret"),
            Some(&controller.device_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // 令牌用**会话级密钥**验签（不是控制面 ticket_secret），且绑定两端设备。
    let claims = er_server::data_token::verify(secret.as_bytes(), token, er_server::util::now_ms())
        .expect("token verifies with the session secret");
    assert!(
        er_server::data_token::verify(
            state.config.ticket_secret.as_bytes(),
            token,
            er_server::util::now_ms()
        )
        .is_err(),
        "the control-plane secret must not verify a data token"
    );
    assert!(claims.allows(host.device.id));
    assert!(claims.allows(controller.device.id));
    assert!(!claims.allows(stranger.device.id));
}

#[tokio::test]
async fn admin_domain_is_separate_and_audited() {
    let mut cfg = support::config();
    cfg.admin_bootstrap_token = "bootstrap-ops".into();
    cfg.admin_secret = "admin-domain-secret-0123456789".into();
    let db = er_server::db::Db::for_test().await.expect("test database");
    let state = er_server::AppState::with_db(cfg, db).await.expect("state");
    let router = support::router(&state);

    let pair = support::register_user(&router, "target@example.com").await;

    // 1) 用户令牌打 /admin/* → 403（独立鉴权域）。
    let (status, body) = support::call(
        &router,
        support::request("GET", "/admin/audit", Some(&pair.access_token), None),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "user token on /admin/audit: {body}"
    );

    // 2) 引导令牌换 admin 令牌。
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/admin/session",
            None,
            Some(serde_json::json!({ "bootstrap_token": "bootstrap-ops", "operator": "ops-7" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "admin session: {body}");
    let admin_token = body["token"].as_str().expect("token").to_string();
    assert!(admin_token.starts_with("ad1."));

    // 3) 错误的引导令牌 → 403。
    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            "/admin/session",
            None,
            Some(serde_json::json!({ "bootstrap_token": "wrong" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 4) 查用户 → 200，带 status。
    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/admin/users/{}", pair.user.id),
            Some(&admin_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "admin user: {body}");
    assert_eq!(body["status"], "active");

    // 5) 封禁 → 204，用户登录被拒。
    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/admin/users/{}/ban", pair.user.id),
            Some(&admin_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/auth/login",
            None,
            Some(serde_json::json!({
                "identifier": "target@example.com",
                "password": "correct horse battery",
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "banned login: {body}");
    support::assert_error(&body, "AUTH_FORBIDDEN");

    // 6) 解封 → 恢复。
    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/admin/users/{}/unban", pair.user.id),
            Some(&admin_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // 6.5) 全量会话查询：能看到刚建过的会话（本用例没有建，但接口要能用）。
    let (status, body) = support::call(
        &router,
        support::request("GET", "/admin/sessions?limit=5", Some(&admin_token), None),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "admin sessions: {body}");
    assert!(body["items"].is_array());

    // 7) 全量审计里能看到 admin 操作（含操作者）。
    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            "/admin/audit?action=admin.ban",
            Some(&admin_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let items = body["items"].as_array().expect("items");
    assert!(!items.is_empty(), "admin actions must be audited: {body}");
    assert_eq!(items[0]["action"], "admin.ban");
}

#[tokio::test]
async fn admin_publishes_version_policy_and_toggles_switches() {
    let mut cfg = support::config();
    cfg.admin_bootstrap_token = "bootstrap-ops".into();
    cfg.admin_secret = "admin-domain-secret-0123456789".into();
    // 开关是全局 Redis 键：给这个用例一个专属名字，避免和并行用例互相干扰。
    cfg.unattended_switch = format!(
        "unattended_allowed_{}",
        er_core::ids::Id128::generate()
            .encode()
            .to_ascii_lowercase()
    );
    let db = er_server::db::Db::for_test().await.expect("test database");
    let state = er_server::AppState::with_db(cfg, db).await.expect("state");
    let router = support::router(&state);

    // 换 admin 令牌。
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/admin/session",
            None,
            Some(serde_json::json!({ "bootstrap_token": "bootstrap-ops", "operator": "ops-9" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let admin = body["token"].as_str().expect("token").to_string();

    // 发布策略：非法版本号拒。
    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            "/admin/version",
            Some(&admin),
            Some(serde_json::json!({
                "platform": "macos",
                "min_supported_version": "1.0",
                "latest_version": "1.2.3",
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "1.0 is a valid x.y version");

    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            "/admin/version",
            Some(&admin),
            Some(serde_json::json!({
                "platform": "macos",
                "min_supported_version": "not-a-version",
                "latest_version": "1.2.3",
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 正式发布：/version 返回数据库里的策略（带平台头）。
    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            "/admin/version",
            Some(&admin),
            Some(serde_json::json!({
                "platform": "macos",
                "min_supported_version": "1.4.0",
                "latest_version": "1.9.0",
                "rollout_percent": 25,
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let mut request = support::request("GET", "/api/v1/version", None, None);
    request
        .headers_mut()
        .insert("x-er-platform", "macos".parse().unwrap());
    let (status, body) = support::call(&router, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["min_supported_version"], "1.4.0");
    assert_eq!(body["latest_version"], "1.9.0");

    // 其它平台没有策略：回退到配置里的下限。
    let (status, body) = support::call(
        &router,
        support::request("GET", "/api/v1/version", None, None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["min_supported_version"],
        state.config.min_client_version.as_str()
    );

    // 开关：关掉无人值守后，设置 unattended 策略应被拒。
    let pair = support::register_user(&router, "switch@example.com").await;
    let device = support::register_device(
        &router,
        &pair.access_token,
        "Host",
        er_proto::capability::Platform::Macos,
    )
    .await;
    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            "/admin/switches",
            Some(&admin),
            Some(serde_json::json!({ "name": "unattended_allowed", "enabled": false })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = support::call(
        &router,
        support::request(
            "PATCH",
            &format!("/api/v1/devices/{}/policy", device.device.id),
            Some(&pair.access_token),
            Some(serde_json::json!({
                "policy": "unattended",
                "confirmed_at": er_server::util::now_ms(),
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    support::assert_error(&body, "UNATTENDED_DISABLED");

    // 打开后又能设。
    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            "/admin/switches",
            Some(&admin),
            Some(serde_json::json!({ "name": "unattended_allowed", "enabled": true })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = support::call(
        &router,
        support::request(
            "PATCH",
            &format!("/api/v1/devices/{}/policy", device.device.id),
            Some(&pair.access_token),
            Some(serde_json::json!({
                "policy": "unattended",
                "confirmed_at": er_server::util::now_ms(),
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn update_manifest_follows_rollout_and_signature() {
    let mut cfg = support::config();
    cfg.admin_bootstrap_token = "bootstrap-ops".into();
    cfg.admin_secret = "admin-domain-secret-0123456789".into();
    let db = er_server::db::Db::for_test().await.expect("test database");
    let state = er_server::AppState::with_db(cfg, db).await.expect("state");
    let router = support::router(&state);

    // 没有产物时 404（不假装有更新）。
    let (status, _) = support::call(
        &router,
        support::request("GET", "/api/v1/update?platform=macos", None, None),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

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

    // 发布产物：签名由发布脚本生成，这里塞一个占位串（服务端不验，客户端验）。
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/admin/releases",
            Some(&admin),
            Some(serde_json::json!({
                "platform": "macos",
                "version": "1.4.0",
                "url": "https://dl.example/x.dmg",
                "sha256": "a".repeat(64),
                "signature": "c2ln",
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    // 非法 sha256 → 400。
    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            "/admin/releases",
            Some(&admin),
            Some(serde_json::json!({
                "platform": "macos",
                "version": "1.4.0",
                "url": "https://dl.example/x.dmg",
                "sha256": "zz",
                "signature": "c2ln",
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 灰度 0%：带设备头的请求拿不到（available=false）。
    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            "/admin/version",
            Some(&admin),
            Some(serde_json::json!({
                "platform": "macos",
                "min_supported_version": "1.0.0",
                "latest_version": "1.4.0",
                "rollout_percent": 0,
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let mut request = support::request(
        "GET",
        "/api/v1/update?platform=macos&current=1.0.0",
        None,
        None,
    );
    request
        .headers_mut()
        .insert("x-er-device-id", "dev_rollout_test".parse().unwrap());
    let (status, body) = support::call(&router, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["available"], false);
    assert_eq!(body["version"], "1.4.0");
    assert_eq!(body["url"], "https://dl.example/x.dmg");

    // 100%：同一设备拿得到；当前版本低于下限时 mandatory=true。
    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            "/admin/version",
            Some(&admin),
            Some(serde_json::json!({
                "platform": "macos",
                "min_supported_version": "1.2.0",
                "latest_version": "1.4.0",
                "rollout_percent": 100,
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let mut request = support::call_router_request(
        &router,
        "GET",
        "/api/v1/update?platform=macos&current=1.1.0",
    );
    request
        .headers_mut()
        .insert("x-er-device-id", "dev_rollout_test".parse().unwrap());
    let (status, body) = support::call(&router, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["available"], true);
    assert_eq!(
        body["mandatory"], true,
        "1.1.0 < 1.2.0 must force an update"
    );
}

#[tokio::test]
async fn client_posture_is_audited_and_needs_a_device_token() {
    let state = support::state().await;
    let router = support::router(&state);
    let pair = support::register_user(&router, "posture@example.com").await;
    let device = support::register_device(
        &router,
        &pair.access_token,
        "Posture",
        er_proto::capability::Platform::Macos,
    )
    .await;

    // 设备令牌：记录审计并 204。
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/client/posture",
            Some(&device.device_token),
            Some(serde_json::json!({ "debugger_attached": true, "debug_symbols": false })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    // 用户令牌：没有设备身份，拒。
    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/client/posture",
            Some(&pair.access_token),
            Some(serde_json::json!({ "debugger_attached": false })),
        ),
    )
    .await;
    assert!(
        status.is_client_error(),
        "user token must not report posture: {status}"
    );

    // 审计里能查到，且只有布尔值（不含任何机器信息）。
    let (status, body) = support::call(
        &router,
        support::request(
            "GET",
            "/api/v1/audit?action=client.posture",
            Some(&pair.access_token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let items = body["items"].as_array().expect("items");
    assert!(!items.is_empty(), "posture must be audited: {body}");
}

// ── 改密（G34） ────────────────────────────────────────────────────────────
//
// 三条用例覆盖改密的三个关键性质：能改、旧口令必须对、改完旧令牌不能再用。
// 第三条最重要——「改密后旧会话还能刷新」等于改密没生效。

/// 注册一个新账号，返回 (access_token, refresh_token)。
async fn register_fresh(router: &axum::Router, email: &str, password: &str) -> (String, String) {
    let (status, body) = support::call(
        router,
        support::request(
            "POST",
            "/api/v1/auth/register",
            None,
            Some(json!({
                "email": email,
                "password": password,
                "display_name": "Pwd"
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    (
        body["access_token"].as_str().unwrap().to_string(),
        body["refresh_token"].as_str().unwrap().to_string(),
    )
}

#[tokio::test]
async fn password_change_requires_the_current_password() {
    let state = support::state().await;
    let router = support::router(&state);
    let (access, _) = register_fresh(&router, "pwd-wrong@example.com", "old password 123").await;

    let (status, body) = support::call(
        &router,
        support::request(
            "PUT",
            "/api/v1/me/password",
            Some(&access),
            Some(json!({
                "current_password": "not the password",
                "new_password": "new password 456"
            })),
        ),
    )
    .await;
    // 与登录失败同码：不能借改密接口探测口令。
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["code"], "AUTH_INVALID_CREDENTIALS");
}

#[tokio::test]
async fn password_change_rejects_a_weak_or_unchanged_new_password() {
    let state = support::state().await;
    let router = support::router(&state);
    let (access, _) = register_fresh(&router, "pwd-policy@example.com", "old password 123").await;

    let (status, body) = support::call(
        &router,
        support::request(
            "PUT",
            "/api/v1/me/password",
            Some(&access),
            Some(json!({ "current_password": "old password 123", "new_password": "short" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, body) = support::call(
        &router,
        support::request(
            "PUT",
            "/api/v1/me/password",
            Some(&access),
            Some(json!({
                "current_password": "old password 123",
                "new_password": "old password 123"
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

#[tokio::test]
async fn password_change_switches_the_credential_and_kills_old_refresh_tokens() {
    let state = support::state().await;
    let router = support::router(&state);
    let (access, refresh) = register_fresh(&router, "pwd-ok@example.com", "old password 123").await;

    let (status, _) = support::call(
        &router,
        support::request(
            "PUT",
            "/api/v1/me/password",
            Some(&access),
            Some(json!({
                "current_password": "old password 123",
                "new_password": "brand new 456"
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // 旧口令登录失败、新口令登录成功。
    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/auth/login",
            None,
            Some(json!({ "identifier": "pwd-ok@example.com", "password": "old password 123" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "旧口令必须失效");

    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/auth/login",
            None,
            Some(json!({ "identifier": "pwd-ok@example.com", "password": "brand new 456" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "新口令必须可用");

    // **关键**：改密前签发的 refresh token 必须已经失效。
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/auth/refresh",
            None,
            Some(json!({ "refresh_token": refresh })),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "改密后旧 refresh token 必须失效：{body}"
    );
}

// ── 配对列表与详情（G34） ──────────────────────────────────────────────────
//
// 两个性质必须验到：① 列表**只返回自己的**配对（横向越权）；
// ② 列表**不含配对码**（配对码只在创建时返回一次，列表吐出来就名存实亡）。

#[tokio::test]
async fn pairing_list_only_shows_own_records_and_never_leaks_the_code() {
    let state = support::state().await;
    let router = support::router(&state);

    let (a_access, _) = register_fresh(&router, "pair-a@example.com", "password aaa 1").await;
    let (status, device) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/devices",
            Some(&a_access),
            Some(json!({
                "name": "A 的机器",
                "capabilities": er_proto::capability::Capabilities::baseline(
                    er_proto::capability::Platform::Macos
                ),
                "public_key": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                "os_version": "14.0"
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{device}");
    let device_id = device["device"]["id"].as_str().unwrap().to_string();

    let (status, created) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/pairings",
            Some(&a_access),
            Some(json!({ "device_id": device_id })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let pairing_id = created["id"].as_str().unwrap().to_string();
    assert!(created["code"].is_string(), "创建时必须返回配对码");

    let (status, page) = support::call(
        &router,
        support::request("GET", "/api/v1/pairings", Some(&a_access), None),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    let item = &page["items"][0];
    assert_eq!(item["id"], pairing_id);
    assert_eq!(item["confirmed"], false);
    assert!(item.get("code").is_none(), "列表绝不能返回配对码：{item}");

    let (b_access, _) = register_fresh(&router, "pair-b@example.com", "password bbb 2").await;
    let (status, page_b) = support::call(
        &router,
        support::request("GET", "/api/v1/pairings", Some(&b_access), None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        page_b["items"].as_array().unwrap().len(),
        0,
        "B 不该看到 A 的配对：{page_b}"
    );

    let (status, _) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/pairings/{pairing_id}"),
            Some(&b_access),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "越权与不存在同响应");

    let (status, detail) = support::call(
        &router,
        support::request(
            "GET",
            &format!("/api/v1/pairings/{pairing_id}"),
            Some(&a_access),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["id"], pairing_id);
    assert!(detail.get("code").is_none());
}

// ── 撤销设备后配对码必须作废（G19） ──────────────────────────────────────
//
// 场景：设备被撤销，但有人手里还拿着未过期的配对码。
// 如果撤销只改 devices.revoked 而不管 pairings，那个人仍能把设备重新配上。

#[tokio::test]
async fn revoking_a_device_invalidates_its_pending_pairing_codes() {
    let state = support::state().await;
    let router = support::router(&state);

    let (access, _) = register_fresh(&router, "revoke-pair@example.com", "password ccc 3").await;
    let (status, device) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/devices",
            Some(&access),
            Some(json!({
                "name": "要被撤销的机器",
                "capabilities": er_proto::capability::Capabilities::baseline(
                    er_proto::capability::Platform::Macos
                ),
                "public_key": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                "os_version": "14.0"
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{device}");
    let device_id = device["device"]["id"].as_str().unwrap().to_string();

    // 建一个配对，拿到码。
    let (status, pairing) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/pairings",
            Some(&access),
            Some(json!({ "device_id": device_id })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{pairing}");
    let pairing_id = pairing["id"].as_str().unwrap().to_string();
    let code = pairing["code"].as_str().unwrap().to_string();

    // 撤销设备。
    let (status, _) = support::call(
        &router,
        support::request(
            "POST",
            &format!("/api/v1/devices/{device_id}/revoke"),
            Some(&access),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // 配对记录必须已经不在列表里。
    let (status, page) = support::call(
        &router,
        support::request("GET", "/api/v1/pairings", Some(&access), None),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(
        page["items"].as_array().unwrap().len(),
        0,
        "撤销设备后不该还留着它的配对码：{page}"
    );

    // 拿旧码去确认必须失败。
    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/pairings/confirm",
            Some(&access),
            Some(json!({ "pairing_id": pairing_id, "code": code })),
        ),
    )
    .await;
    assert!(
        status.is_client_error(),
        "撤销后旧配对码不能还能确认，实际 {status}：{body}"
    );
}

// ── 一台设备只绑一次（P3-T2） ────────────────────────────────────────────
//
// 文档一直承诺 `POST /devices` 重复注册返回 2005（DeviceAlreadyBound），
// 但代码从来没查过——同一个公钥注册两次会**悄悄多出一台设备**，
// 而 `DeviceAlreadyBound` 这个错误码在 er-core 之外一次都没被用过。

#[tokio::test]
async fn registering_the_same_public_key_twice_is_rejected() {
    let state = support::state().await;
    let router = support::router(&state);
    let (access, _) = register_fresh(&router, "dup-device@example.com", "password ddd 4").await;

    let body = json!({
        "name": "书房 Mac",
        "capabilities": er_proto::capability::Capabilities::baseline(
            er_proto::capability::Platform::Macos
        ),
        "public_key": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "os_version": "14.0"
    });

    let (status, first) = support::call(
        &router,
        support::request("POST", "/api/v1/devices", Some(&access), Some(body.clone())),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{first}");

    let (status, second) = support::call(
        &router,
        support::request("POST", "/api/v1/devices", Some(&access), Some(body)),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{second}");
    assert_eq!(
        second["er_code"], "ER-2005",
        "重复绑定要给 DeviceAlreadyBound，不是笼统的存储错误"
    );
}

// ── 令牌换新要留审计 ────────────────────────────────────────────────────
//
// 文档 §4.1 把 `auth.refresh` 列进审计动作清单，但处理器从来没写过。
// 换令牌是攻击者拿到 refresh token 之后必做的一步，没有审计就没有痕迹。

#[tokio::test]
async fn refreshing_tokens_is_audited() {
    let state = support::state().await;
    let router = support::router(&state);
    let (_, refresh) = register_fresh(&router, "audit-refresh@example.com", "password eee 5").await;

    let (status, body) = support::call(
        &router,
        support::request(
            "POST",
            "/api/v1/auth/refresh",
            None,
            Some(json!({ "refresh_token": refresh })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // 审计表里必须出现 auth.refresh。
    let rows: Vec<(String,)> =
        sqlx::query_as("SELECT action FROM audit_log WHERE action = 'auth.refresh' LIMIT 1")
            .fetch_all(state.db.pool())
            .await
            .expect("query audit");
    assert!(!rows.is_empty(), "换令牌必须在审计里留下 auth.refresh");
}
