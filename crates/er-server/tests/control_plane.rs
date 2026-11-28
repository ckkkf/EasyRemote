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
    support::assert_error(&body, "SESSION_VERSION_MISMATCH");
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
    assert_eq!(body.as_array().unwrap().len(), 2);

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

    // Double approve is a conflict.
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
    assert_eq!(body.as_array().unwrap().len(), 1);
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
    let state = er_server::AppState::new(cfg).await.expect("state");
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
    let (status, body) =
        support::create_session(&router, &controller.device_token, &host.device, "control").await;
    assert_eq!(status, StatusCode::CONFLICT);
    support::assert_error(&body, "DEVICE_OFFLINE");

    // With the host present in the presence hub the server approves without a
    // round trip and returns a verifiable ticket immediately.
    let _registration = state.hub.register(host.device.id, pair.user.id);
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
    support::assert_error(&body, "SESSION_VERSION_MISMATCH");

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

    let denied = state
        .db
        .call_domain(|conn| Ok(er_server::db::count_audit(conn, "session.deny")?))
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

    let actions = state
        .db
        .call_domain(|conn| {
            let mut stmt = conn.prepare("SELECT action FROM audit_log ORDER BY id")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            let mut out: Vec<String> = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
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
    let details = state
        .db
        .call_domain(|conn| {
            let mut stmt = conn.prepare("SELECT COALESCE(detail, '') FROM audit_log")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            let mut out: Vec<String> = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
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
    state
        .db
        .call_domain(move |conn| {
            conn.execute(
                "UPDATE sessions SET expires_at = 1 WHERE id = ?1",
                [session_text],
            )?;
            Ok(())
        })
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
    let devices = body.as_array().expect("device list");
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
    assert_eq!(status, StatusCode::FORBIDDEN, "revoked token must be refused: {body}");
    support::assert_error(&body, "DEVICE_REVOKED");
}

