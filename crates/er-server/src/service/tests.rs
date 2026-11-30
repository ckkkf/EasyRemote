//! 会话编排的单元测试（从 `service.rs` 拆出）。

use super::*;
use crate::service::candidates::{merge_candidates, validate_candidates};
use er_proto::api::{CandidateDto, SessionMode, SessionState};
use er_proto::capability::SessionPermissions;

#[test]
fn permissions_are_clamped_by_mode() {
    let requested = SessionPermissions {
        video: true,
        audio: true,
        input: true,
        clipboard: true,
        files: true,
        files_write: true,
    };
    let view = permissions_for_mode(SessionMode::View, Some(requested));
    assert!(view.video && view.audio);
    assert!(!view.input && !view.files && !view.clipboard);
    let files = permissions_for_mode(SessionMode::Files, Some(requested));
    assert!(files.files && files.files_write);
    assert!(!files.video && !files.audio && !files.input);
    let control = permissions_for_mode(SessionMode::Control, None);
    assert_eq!(control, SessionPermissions::control());
}

#[test]
fn state_and_mode_roundtrip() {
    for state in [
        SessionState::Pending,
        SessionState::Approved,
        SessionState::Active,
        SessionState::Ended,
        SessionState::Rejected,
        SessionState::Expired,
    ] {
        assert_eq!(parse_state(state_str(state)).unwrap(), state);
    }
    for mode in [SessionMode::Control, SessionMode::View, SessionMode::Files] {
        assert_eq!(parse_mode(mode_str(mode)).unwrap(), mode);
    }
    assert!(parse_state("bogus").is_err());
    assert!(parse_mode("bogus").is_err());
    assert!(parse_platform("bogus").is_err());
}

#[test]
fn platform_parsing_covers_registry() {
    for (raw, expected) in [
        ("windows", Platform::Windows),
        ("macos", Platform::Macos),
        ("linux", Platform::Linux),
        ("android", Platform::Android),
        ("ios", Platform::Ios),
        ("web", Platform::Web),
    ] {
        assert_eq!(parse_platform(raw).unwrap(), expected);
    }
}

#[test]
fn candidate_validation_and_merge() {
    let candidate = CandidateDto {
        kind: "host".into(),
        address: "127.0.0.1:5000".into(),
        priority: CandidateDto::priority_for("host"),
        protocol: "udp".into(),
        related: None,
    };
    assert!(validate_candidates(std::slice::from_ref(&candidate)).is_ok());
    assert!(validate_candidates(&[]).is_err());
    let too_many = vec![candidate.clone(); MAX_CANDIDATES + 1];
    assert!(validate_candidates(&too_many).is_err());
    let invalid = CandidateDto {
        address: String::new(),
        ..candidate.clone()
    };
    assert!(validate_candidates(&[invalid]).is_err());
    let record = db::CandidateRecord {
        device_id: DeviceId::generate(),
        generation: 3,
        payload: serde_json::to_string(&[candidate.clone(), candidate.clone()]).unwrap(),
    };
    let (merged, generation) = merge_candidates(&[record]).unwrap();
    assert_eq!(merged.len(), 1);
    assert_eq!(generation, 3);
}

#[test]
fn device_dto_parses_stored_capabilities() {
    let caps = Capabilities::baseline(Platform::Macos);
    let user = UserId::generate();
    let device = DeviceRecord {
        id: DeviceId::generate(),
        user_id: user,
        name: "Mac".into(),
        platform: "macos".into(),
        app_version: "0.1.0".into(),
        os_version: "15".into(),
        public_key: "pk".into(),
        fingerprint: "0123456789abcdef".into(),
        capabilities: serde_json::to_string(&caps).unwrap(),
        token_hash: "hash".into(),
        signing_key: None,
        device_code: "100000002".into(),
        virtual_ip: Some("10.144.7.3".into()),
        policy: "approval".into(),
        connect_password_hash: None,
        unattended_confirmed_at: None,
        can_host: true,
        trusted: true,
        revoked: false,
        last_seen: 7,
        created_at: 3,
    };
    let dto = device_dto(&device, true).unwrap();
    assert_eq!(dto.platform, Platform::Macos);
    assert!(dto.online && dto.trusted);
    assert_eq!(dto.last_seen, 7);
    let broken = DeviceRecord {
        capabilities: "not-json".into(),
        ..device
    };
    assert!(device_dto(&broken, false).is_err());
}
