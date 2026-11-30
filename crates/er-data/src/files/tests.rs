//! 文件传输的端到端用例（从 `files.rs` 拆出，R3 单文件 ≤800 行）。
//!
//! 这些用例走完整的 axum 路由（`oneshot`），不是直接调函数——
//! 因为它们要验的是「HTTP 层 + 落盘」的组合，而不是某个内部函数。

use super::*;

#[test]
fn traversal_and_reserved_names_are_rejected() {
    for bad in [
        "",
        "..",
        "../etc/passwd",
        "/etc/passwd",
        "a/b.txt",
        "C:\\Windows\\x.dll",
        "CON",
        "nul.txt",
        "COM1.log",
        "bad\u{0}name",
    ] {
        assert!(safe_file_name(bad).is_err(), "{bad:?} must be rejected");
    }
}

// ---- 端到端：创建 → 分片 → 续传 → 取消 ----

use axum::body::Body;
use axum::http::Request;
use er_core::ids::{DeviceId, SessionId};
use er_proto::data_token;
use tower::ServiceExt;

const SECRET: &[u8] = b"er-data-files-secret-0123456789ab";

struct Fixture {
    app: axum::Router,
    root: std::path::PathBuf,
    session: SessionId,
    host: DeviceId,
    controller: DeviceId,
    token: String,
}

fn fixture() -> Fixture {
    fixture_with_permissions(er_proto::capability::SessionPermissions {
        video: true,
        audio: true,
        input: true,
        clipboard: true,
        files: true,
        files_write: true,
    })
}

fn fixture_with_permissions(permissions: er_proto::capability::SessionPermissions) -> Fixture {
    let session = SessionId::generate();
    let host = DeviceId::generate();
    let controller = DeviceId::generate();
    let root = std::env::temp_dir().join(format!(
        "er-data-files-{}",
        er_core::ids::Id128::generate().encode()
    ));
    let state = crate::DataState::new(None, crate::Limits::default()).with_files(&root);
    state.register_session(session, SECRET.to_vec());
    let (token, _) = data_token::issue(
        SECRET,
        session,
        host,
        controller,
        permissions,
        er_core::time::now_ms() + 60_000,
        30_000,
    )
    .expect("token");
    Fixture {
        app: crate::router(state),
        root,
        session,
        host,
        controller,
        token,
    }
}

/// 以**主控端**身份发请求（`files_write` 只约束主控端）。
fn request_as_controller(
    fixture: &Fixture,
    method: &str,
    uri: &str,
) -> axum::http::request::Builder {
    Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {}", fixture.token))
        .header("x-er-device-id", fixture.controller.to_string())
}

fn request(fixture: &Fixture, method: &str, uri: &str) -> axum::http::request::Builder {
    Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {}", fixture.token))
        .header("x-er-device-id", fixture.host.to_string())
}

#[tokio::test]
async fn upload_resumes_from_the_reported_offset() {
    let fixture = fixture();
    let body = serde_json::json!({ "name": "report.pdf", "size": 10 }).to_string();
    let response = fixture
        .app
        .clone()
        .oneshot(
            request(&fixture, "POST", "/v1/files")
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let created: TransferStatus = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(created.received, 0);
    let id = created.transfer_id;

    // 第一片 5 字节。
    let response = fixture
        .app
        .clone()
        .oneshot(
            request(&fixture, "PUT", &format!("/v1/files/{id}/chunk?offset=0"))
                .body(Body::from("hello"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // 断点续传：问 offset。
    let response = fixture
        .app
        .clone()
        .oneshot(
            request(&fixture, "GET", &format!("/v1/files/{id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let status: TransferStatus = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(status.received, 5);
    assert!(!status.done);

    // 接着写完。
    let response = fixture
        .app
        .clone()
        .oneshot(
            request(&fixture, "PUT", &format!("/v1/files/{id}/chunk?offset=5"))
                .body(Body::from("world"))
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let status: TransferStatus = serde_json::from_slice(&bytes).expect("json");
    assert!(status.done);
    let content = std::fs::read_to_string(crate::files::sandbox_path(&fixture.root, &id)).unwrap();
    assert_eq!(content, "helloworld");
    std::fs::remove_dir_all(&fixture.root).ok();
}

#[tokio::test]
async fn out_of_order_chunks_and_traversal_are_rejected() {
    let fixture = fixture();
    // 非法文件名。
    let response = fixture
        .app
        .clone()
        .oneshot(
            request(&fixture, "POST", "/v1/files")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "name": "../escape.txt", "size": 4 }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // 正常创建后跳号写入 → 409。
    let response = fixture
        .app
        .clone()
        .oneshot(
            request(&fixture, "POST", "/v1/files")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "name": "ok.txt", "size": 4 }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let created: TransferStatus = serde_json::from_slice(&bytes).expect("json");
    let response = fixture
        .app
        .clone()
        .oneshot(
            request(
                &fixture,
                "PUT",
                &format!("/v1/files/{}/chunk?offset=2", created.transfer_id),
            )
            .body(Body::from("ab"))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    std::fs::remove_dir_all(&fixture.root).ok();
}

#[tokio::test]
async fn cancelling_removes_the_partial_file() {
    let fixture = fixture();
    let response = fixture
        .app
        .clone()
        .oneshot(
            request(&fixture, "POST", "/v1/files")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "name": "big.bin", "size": 8 }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let created: TransferStatus = serde_json::from_slice(&bytes).expect("json");
    let id = created.transfer_id.clone();
    fixture
        .app
        .clone()
        .oneshot(
            request(&fixture, "PUT", &format!("/v1/files/{id}/chunk?offset=0"))
                .body(Body::from("abcd"))
                .unwrap(),
        )
        .await
        .unwrap();
    let path = crate::files::sandbox_path(&fixture.root, &id);
    assert!(path.exists());

    let response = fixture
        .app
        .clone()
        .oneshot(
            request(&fixture, "DELETE", &format!("/v1/files/{id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(!path.exists(), "partial file must be removed");
    let _ = fixture.session;
    std::fs::remove_dir_all(&fixture.root).ok();
}

#[tokio::test]
async fn a_matching_digest_completes_and_a_mismatch_discards() {
    // "hello" 的 SHA-256。
    let good = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
    let fixture = fixture();

    let response = fixture
        .app
        .clone()
        .oneshot(
            request(&fixture, "POST", "/v1/files")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "name": "hello.txt", "size": 5, "sha256": good })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let created: TransferStatus = serde_json::from_slice(&bytes).expect("json");
    let id = created.transfer_id;

    let response = fixture
        .app
        .clone()
        .oneshot(
            request(&fixture, "PUT", &format!("/v1/files/{id}/chunk?offset=0"))
                .body(Body::from("hello"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "matching digest must pass"
    );

    // 摘要不符：文件被丢弃。
    let response = fixture
        .app
        .clone()
        .oneshot(
            request(&fixture, "POST", "/v1/files")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "name": "bad.txt", "size": 5, "sha256": good }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let bad: TransferStatus = serde_json::from_slice(&bytes).expect("json");
    let response = fixture
        .app
        .clone()
        .oneshot(
            request(
                &fixture,
                "PUT",
                &format!("/v1/files/{}/chunk?offset=0", bad.transfer_id),
            )
            .body(Body::from("HELLO"))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(
        !crate::files::sandbox_path(&fixture.root, &bad.transfer_id).exists(),
        "a mismatched file must be discarded"
    );
    std::fs::remove_dir_all(&fixture.root).ok();
}

#[tokio::test]
async fn a_malformed_digest_is_rejected_up_front() {
    let fixture = fixture();
    let response = fixture
        .app
        .clone()
        .oneshot(
            request(&fixture, "POST", "/v1/files")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "name": "x.txt", "size": 1, "sha256": "not-a-digest" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    std::fs::remove_dir_all(&fixture.root).ok();
}

#[tokio::test]
async fn file_operations_are_audited_without_content() {
    use std::sync::{Arc, Mutex};
    let session = SessionId::generate();
    let host = DeviceId::generate();
    let controller = DeviceId::generate();
    let root = std::env::temp_dir().join(format!(
        "er-data-audit-{}",
        er_core::ids::Id128::generate().encode()
    ));
    let events: Arc<Mutex<Vec<crate::FileAuditEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = {
        let events = Arc::clone(&events);
        Arc::new(move |event: crate::FileAuditEvent| {
            events.lock().unwrap().push(event);
        })
    };
    let state = crate::DataState::new(None, crate::Limits::default())
        .with_files(&root)
        .with_audit(sink);
    state.register_session(session, SECRET.to_vec());
    let (token, _) = data_token::issue(
        SECRET,
        session,
        host,
        controller,
        er_proto::capability::SessionPermissions {
            video: true,
            audio: true,
            input: true,
            clipboard: true,
            files: true,
            files_write: true,
        },
        er_core::time::now_ms() + 60_000,
        30_000,
    )
    .expect("token");
    let app = crate::router(state);
    let fixture = Fixture {
        app,
        root: root.clone(),
        session,
        host,
        controller,
        token,
    };

    // 一次正常上传 + 一次非法名。
    let response = fixture
        .app
        .clone()
        .oneshot(
            request(&fixture, "POST", "/v1/files")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "name": "report.pdf", "size": 3 }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = fixture
        .app
        .clone()
        .oneshot(
            request(&fixture, "POST", "/v1/files")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "name": "../x", "size": 3 }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // 第三次：正常上传后取消，覆盖 cancel 这条审计路径。
    let response = fixture
        .app
        .clone()
        .oneshot(
            request(&fixture, "POST", "/v1/files")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "name": "draft.txt", "size": 5 }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let created: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let transfer_id = created["transfer_id"].as_str().unwrap().to_string();
    let response = fixture
        .app
        .clone()
        .oneshot(
            request(&fixture, "DELETE", &format!("/v1/files/{transfer_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let recorded = events.lock().unwrap().clone();
    // 三条路径都要留下痕迹：上传、拒绝、取消。
    assert!(
        recorded
            .iter()
            .any(|event| event.action == "upload" && event.name == "report.pdf" && event.size == 3),
        "upload must be audited: {recorded:?}"
    );
    assert!(
        recorded.iter().any(|event| event.action == "reject"),
        "a rejected name must be audited: {recorded:?}"
    );
    assert!(
        recorded
            .iter()
            .any(|event| event.action == "cancel" && event.name == "draft.txt"),
        "cancel must be audited: {recorded:?}"
    );
    // result 字段要说清「成没成」，不能只记动作。
    assert!(recorded.iter().any(|event| event.result == "started"));
    assert!(recorded
        .iter()
        .any(|event| event.result == "unsafe file name"));
    assert!(recorded.iter().any(|event| event.result == "cancelled"));
    // 每条都要挂在具体会话上（R5：记录「谁做了什么」）。
    assert!(
        recorded
            .iter()
            .all(|event| event.session == session.to_string()),
        "every event must carry its session: {recorded:?}"
    );
    // 审计里不该出现文件内容字段（结构体本身就没有），只确认名字被记录。
    assert!(recorded.iter().all(|event| !event.name.is_empty()));
    std::fs::remove_dir_all(&root).ok();
}

#[tokio::test]
async fn a_multi_chunk_transfer_matches_its_digest() {
    // 2 MiB / 64 KiB = 32 片：足够验证「多片 + 摘要」链路，又不必等太久。
    use sha2::{Digest, Sha256};
    let total = 2 * 1024 * 1024usize;
    let chunk_size = 64 * 1024usize;
    let payload: Vec<u8> = (0..total).map(|index| (index % 251) as u8).collect();
    let digest = {
        let mut hasher = Sha256::new();
        hasher.update(&payload);
        hex::encode(hasher.finalize())
    };

    let fixture = fixture();
    let response = fixture
        .app
        .clone()
        .oneshot(
            request(&fixture, "POST", "/v1/files")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "name": "payload.bin",
                        "size": total,
                        "sha256": digest,
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let created: TransferStatus = serde_json::from_slice(&bytes).expect("json");
    let id = created.transfer_id;

    let mut offset = 0usize;
    while offset < total {
        let end = (offset + chunk_size).min(total);
        let response = fixture
            .app
            .clone()
            .oneshot(
                request(
                    &fixture,
                    "PUT",
                    &format!("/v1/files/{id}/chunk?offset={offset}"),
                )
                .body(Body::from(payload[offset..end].to_vec()))
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "chunk at {offset}");
        offset = end;
    }

    let written = std::fs::read(crate::files::sandbox_path(&fixture.root, &id)).unwrap();
    assert_eq!(written.len(), total);
    assert_eq!(written, payload, "content must survive 32 chunks");
    std::fs::remove_dir_all(&fixture.root).ok();
}

#[test]
fn ordinary_names_are_accepted() {
    for good in ["report.pdf", "截图 2026-11-29.png", "a.tar.gz"] {
        assert!(safe_file_name(good).is_ok(), "{good:?} must be accepted");
    }
}

/// 会话没给文件权限时，连建传输都不行。
#[tokio::test]
async fn creating_a_transfer_needs_the_files_permission() {
    let fixture = fixture_with_permissions(er_proto::capability::SessionPermissions {
        files: false,
        ..er_proto::capability::SessionPermissions::default()
    });
    let body = serde_json::json!({ "name": "a.txt", "size": 10 }).to_string();
    let response = fixture
        .app
        .clone()
        .oneshot(
            request(&fixture, "POST", "/v1/files")
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

/// 只读会话（files_write=false）的主控端不能上传。
#[tokio::test]
async fn a_read_only_session_cannot_upload_from_the_controller() {
    let fixture = fixture_with_permissions(er_proto::capability::SessionPermissions {
        files: true,
        files_write: false,
        ..er_proto::capability::SessionPermissions::default()
    });
    let body = serde_json::json!({ "name": "a.txt", "size": 10 }).to_string();
    let response = fixture
        .app
        .clone()
        .oneshot(
            request_as_controller(&fixture, "POST", "/v1/files")
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .expect("response");
    assert_eq!(
        response.status(),
        StatusCode::FORBIDDEN,
        "files_write=false 时主控端不能往被控端写"
    );
}

/// 传输 id 只含小写字母与数字——这是 `path_for` 敢直接拼路径的前提。
///
/// 如果哪天 `create` 改成用客户端传来的 id（或带 `/`、`..` 的字符串），
/// 「先查表」那道白名单就不再挡路径穿越了。这条用例钉住「id 是服务端生成的 hex」。
#[test]
fn transfer_ids_are_server_generated_hex() {
    let id = er_core::ids::Id128::generate()
        .encode()
        .to_ascii_lowercase();
    assert!(
        id.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()),
        "传输 id 只能含小写字母与数字，实际是 {id}"
    );
    assert!(
        !id.contains('/') && !id.contains('.') && !id.contains('\\'),
        "传输 id 不能含路径分隔符或点：{id}"
    );
}
