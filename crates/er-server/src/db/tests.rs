//! db 层单元测试：每个测试一个独立 Postgres schema（真实 SQL，不 mock）。

use super::*;
use er_core::ids::{DeviceId, PairingId, SessionId, UserId};
use er_core::time::now_ms;

fn sample_user() -> UserRecord {
    UserRecord {
        id: UserId::generate(),
        email: "a@example.com".into(),
        username: "ada".into(),
        display_name: "Ada".into(),
        password_hash: "hash".into(),
        status: "active".into(),
        created_at: now_ms(),
    }
}

fn sample_device(user_id: UserId) -> DeviceRecord {
    let id = DeviceId::generate();
    // 设备码在账号内唯一：用 id 派生出 9 位数字，避免同一测试里两台设备撞码。
    let digest = crate::util::sha256_hex(id.to_string().as_bytes());
    let code = format!(
        "{:09}",
        u32::from_str_radix(&digest[..8], 16).unwrap_or(0) % 1_000_000_000
    );
    DeviceRecord {
        id,
        user_id,
        name: "Mac".into(),
        platform: "macos".into(),
        app_version: "0.1.0".into(),
        os_version: "15".into(),
        public_key: "pk".into(),
        fingerprint: "abcd".into(),
        capabilities: "{}".into(),
        token_hash: format!("tok-{}", DeviceId::generate()),
        signing_key: None,
        device_code: code,
        virtual_ip: Some(format!(
            "10.144.7.{}",
            2 + (u32::from_str_radix(&digest[8..12], 16).unwrap_or(0) % 250)
        )),
        policy: "approval".into(),
        connect_password_hash: None,
        unattended_confirmed_at: None,
        can_host: true,
        trusted: false,
        revoked: false,
        last_seen: 1,
        created_at: 1,
    }
}

#[tokio::test]
async fn migrations_create_every_table() {
    let db = Db::for_test().await.expect("test database");
    let tables: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = current_schema() AND table_type = 'BASE TABLE'",
    )
    .fetch_one(db.pool())
    .await
    .expect("count tables");
    // 13 张业务表（含 networks、version_policy、release_artifacts）+ sqlx 的 _sqlx_migrations。
    assert_eq!(tables, 14, "unexpected table count");
    db.ping().await.expect("ping");
}

#[tokio::test]
async fn user_crud_and_unique_email() {
    let db = Db::for_test().await.expect("test database");
    let user = sample_user();
    insert_user(db.pool(), &user).await.expect("insert");

    let by_email = find_user_by_email(db.pool(), "a@example.com")
        .await
        .expect("query")
        .expect("present");
    assert_eq!(by_email, user);
    assert_eq!(
        find_user_by_id(db.pool(), user.id).await.unwrap().unwrap(),
        user
    );

    let mut dup = user.clone();
    dup.id = UserId::generate();
    let err = insert_user(db.pool(), &dup)
        .await
        .expect_err("duplicate email");
    assert_eq!(err.into_domain().code, ErrorCode::AuthEmailTaken);

    assert!(find_user_by_id(db.pool(), UserId::generate())
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn device_lifecycle() {
    let db = Db::for_test().await.expect("test database");
    let user = sample_user();
    insert_user(db.pool(), &user).await.expect("insert user");

    let device = sample_device(user.id);
    insert_device(db.pool(), &device)
        .await
        .expect("insert device");
    assert_eq!(
        list_devices_for_presence(db.pool(), user.id)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        find_device_by_token_hash(db.pool(), &device.token_hash)
            .await
            .unwrap()
            .unwrap()
            .id,
        device.id
    );

    let updated = update_device(db.pool(), device.id, Some("Renamed"), Some(true))
        .await
        .unwrap()
        .expect("updated");
    assert_eq!(updated.name, "Renamed");
    assert!(updated.trusted);

    touch_device(db.pool(), device.id, 42).await.unwrap();
    assert_eq!(
        find_device(db.pool(), device.id)
            .await
            .unwrap()
            .unwrap()
            .last_seen,
        42
    );

    assert_eq!(revoke_device(db.pool(), device.id, 43).await.unwrap(), 1);
    assert!(
        find_device(db.pool(), device.id)
            .await
            .unwrap()
            .unwrap()
            .revoked
    );
    // 重复撤销不产生二次副作用。
    assert_eq!(revoke_device(db.pool(), device.id, 44).await.unwrap(), 0);

    assert_eq!(delete_device(db.pool(), device.id).await.unwrap(), 1);
    assert!(find_device(db.pool(), device.id).await.unwrap().is_none());
}

#[tokio::test]
async fn pairing_attempts_and_confirmation() {
    let db = Db::for_test().await.expect("test database");
    let user = sample_user();
    insert_user(db.pool(), &user).await.expect("insert user");
    let device = sample_device(user.id);
    insert_device(db.pool(), &device)
        .await
        .expect("insert device");

    let pairing = PairingRecord {
        id: PairingId::generate(),
        user_id: user.id,
        device_id: device.id,
        code_hash: "hash".into(),
        attempts: 0,
        confirmed: false,
        created_at: 10,
        expires_at: 20,
    };
    insert_pairing(db.pool(), &pairing)
        .await
        .expect("insert pairing");
    assert_eq!(
        find_pairing(db.pool(), pairing.id).await.unwrap().unwrap(),
        pairing
    );

    assert_eq!(
        bump_pairing_attempt(db.pool(), pairing.id).await.unwrap(),
        1
    );
    assert_eq!(
        bump_pairing_attempt(db.pool(), pairing.id).await.unwrap(),
        2
    );
    confirm_pairing(db.pool(), pairing.id).await.unwrap();
    assert!(
        find_pairing(db.pool(), pairing.id)
            .await
            .unwrap()
            .unwrap()
            .confirmed
    );
    assert_eq!(prune_pairings(db.pool(), 21).await.unwrap(), 1);
}

#[tokio::test]
async fn session_candidates_and_refresh_queries() {
    let db = Db::for_test().await.expect("test database");
    let user = sample_user();
    insert_user(db.pool(), &user).await.expect("insert user");
    let host = sample_device(user.id);
    let controller = sample_device(user.id);
    insert_device(db.pool(), &host).await.expect("insert host");
    insert_device(db.pool(), &controller)
        .await
        .expect("insert controller");

    let session = SessionRecord {
        id: SessionId::generate(),
        host_device_id: host.id,
        controller_device_id: controller.id,
        controller_name: controller.name.clone(),
        state: "pending".into(),
        mode: "control".into(),
        permissions: 0b1111,
        reason: None,
        ticket: None,
        relay_json: None,
        created_at: 100,
        expires_at: 200,
        approved_at: None,
        ended_at: None,
        activated_at: None,
        host_activated_at: None,
        controller_activated_at: None,
        path_kind: None,
        path_reported_at: None,
    };
    insert_session(db.pool(), &session)
        .await
        .expect("insert session");
    assert_eq!(
        find_session(db.pool(), session.id).await.unwrap().unwrap(),
        session
    );
    assert_eq!(
        list_sessions_page(db.pool(), user.id, None, None, 20)
            .await
            .unwrap()
            .len(),
        1
    );
    // 批量过期：一条 UPDATE 返回受影响行（以前是查出来再逐条 save）。
    let expired = expire_sessions_bulk(db.pool(), 201).await.unwrap();
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].state, "expired");

    let mut updated = session.clone();
    updated.state = "approved".into();
    updated.ticket = Some("ticket".into());
    save_session(db.pool(), &updated).await.unwrap();
    assert_eq!(
        find_session(db.pool(), session.id)
            .await
            .unwrap()
            .unwrap()
            .state,
        "approved"
    );

    upsert_candidates(db.pool(), session.id, host.id, 1, r#"[{"kind":"host"}]"#, 5)
        .await
        .unwrap();
    upsert_candidates(
        db.pool(),
        session.id,
        host.id,
        1,
        r#"[{"kind":"srflx"}]"#,
        6,
    )
    .await
    .unwrap();
    let candidates = list_candidates(db.pool(), session.id).await.unwrap();
    assert_eq!(candidates.len(), 1);
    assert!(candidates[0].payload.contains("srflx"));

    let refresh = RefreshRecord {
        jti: "j1".into(),
        user_id: user.id,
        family_id: "f1".into(),
        token_hash: "h1".into(),
        issued_at: 1,
        expires_at: 100,
        used_at: None,
        revoked: false,
    };
    insert_refresh(db.pool(), &refresh).await.unwrap();
    assert_eq!(mark_refresh_used(db.pool(), "j1", 5).await.unwrap(), 1);
    assert_eq!(mark_refresh_used(db.pool(), "j1", 6).await.unwrap(), 0);
    assert!(find_refresh(db.pool(), "j1")
        .await
        .unwrap()
        .unwrap()
        .used_at
        .is_some());
    assert_eq!(revoke_family(db.pool(), "f1").await.unwrap(), 1);
    assert!(
        find_refresh(db.pool(), "j1")
            .await
            .unwrap()
            .unwrap()
            .revoked
    );
    assert_eq!(prune_refresh_tokens(db.pool(), 101).await.unwrap(), 1);
}

#[tokio::test]
async fn audit_round_trip() {
    let db = Db::for_test().await.expect("test database");
    let entry = AuditEntry {
        at: 1,
        action: "session.create".into(),
        ..AuditEntry::default()
    };
    insert_audit(db.pool(), &entry).await.expect("insert audit");
    assert_eq!(count_audit(db.pool(), "session.create").await.unwrap(), 1);
    assert_eq!(count_audit(db.pool(), "auth.login").await.unwrap(), 0);
}
