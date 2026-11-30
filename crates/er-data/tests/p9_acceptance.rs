//! P9-T8 验收：1 GiB 文件（断点续传 + SHA-256）、剪贴板双向、路径穿越全拒。
//!
//! 1 GiB 部分标了 `#[ignore]`：它要写 1 GiB 磁盘、跑几十秒，不该拖慢每次 `cargo test`。
//! 手动跑：`cargo test -p er-data --test p9_acceptance -- --ignored --nocapture`

use axum::body::Body;
use axum::http::{Request, StatusCode};
use er_core::ids::{DeviceId, SessionId};
use er_proto::data_token;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use tower::ServiceExt;

const SECRET: &[u8] = b"p9-acceptance-secret-0123456789abcdef";
const MIB: usize = 1024 * 1024;

struct Fixture {
    app: axum::Router,
    root: PathBuf,
    session: SessionId,
    host: DeviceId,
    controller: DeviceId,
    token: String,
}

fn fixture() -> Fixture {
    let session = SessionId::generate();
    let host = DeviceId::generate();
    let controller = DeviceId::generate();
    let root = std::env::temp_dir().join(format!(
        "er-p9-{}",
        er_core::ids::Id128::generate().encode()
    ));
    let state = er_data::DataState::new(
        None,
        er_data::Limits {
            clipboard_writable: true,
            ..er_data::Limits::default()
        },
    )
    .with_files(&root);
    state.register_session(session, SECRET.to_vec());
    let (token, _) = data_token::issue(
        SECRET,
        session,
        host,
        controller,
        // 验收用例要跑文件与剪贴板，所以权限全开。
        er_proto::capability::SessionPermissions {
            video: true,
            audio: true,
            input: true,
            clipboard: true,
            files: true,
            files_write: true,
        },
        er_core::time::now_ms() + 600_000,
        600_000,
    )
    .expect("token");
    Fixture {
        app: er_data::router(state),
        root,
        session,
        host,
        controller,
        token,
    }
}

fn req(fixture: &Fixture, method: &str, uri: &str) -> axum::http::request::Builder {
    Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {}", fixture.token))
        .header("x-er-device-id", fixture.host.to_string())
}

async fn json_body(response: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .expect("body");
    serde_json::from_slice(&bytes).expect("json")
}

fn chunk_bytes(offset: usize, len: usize) -> Vec<u8> {
    (offset..offset + len)
        .map(|index| (index % 251) as u8)
        .collect()
}

async fn upload_chunk(fixture: &Fixture, id: &str, offset: usize, len: usize) {
    let response = fixture
        .app
        .clone()
        .oneshot(
            req(
                fixture,
                "PUT",
                &format!("/v1/files/{id}/chunk?offset={offset}"),
            )
            .body(Body::from(chunk_bytes(offset, len)))
            .unwrap(),
        )
        .await
        .expect("chunk");
    assert_eq!(response.status(), StatusCode::OK, "chunk at {offset}");
}

#[tokio::test]
#[ignore = "写 1 GiB 磁盘，手动跑：-- --ignored"]
async fn one_gib_transfer_resumes_and_matches_its_digest() {
    const TOTAL: usize = 1024 * MIB;
    const CHUNK: usize = MIB;
    const INTERRUPT_AT: usize = 512 * MIB;

    let fixture = fixture();

    let digest = {
        let mut hasher = Sha256::new();
        let mut offset = 0;
        while offset < TOTAL {
            hasher.update(chunk_bytes(offset, CHUNK));
            offset += CHUNK;
        }
        hex::encode(hasher.finalize())
    };

    let started = std::time::Instant::now();
    let response = fixture
        .app
        .clone()
        .oneshot(
            req(&fixture, "POST", "/v1/files")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "name": "one-gib.bin",
                        "size": TOTAL,
                        "sha256": digest,
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("create");
    assert_eq!(response.status(), StatusCode::OK);
    let created = json_body(response).await;
    let id = created["transfer_id"].as_str().expect("id").to_string();

    let mut offset = 0;
    while offset < INTERRUPT_AT {
        upload_chunk(&fixture, &id, offset, CHUNK).await;
        offset += CHUNK;
    }

    let response = fixture
        .app
        .clone()
        .oneshot(
            req(&fixture, "GET", &format!("/v1/files/{id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("status");
    let status = json_body(response).await;
    assert_eq!(
        status["received"].as_u64().expect("received"),
        INTERRUPT_AT as u64,
        "the server must remember how much it already has"
    );

    let mut offset = status["received"].as_u64().expect("received") as usize;
    while offset < TOTAL {
        upload_chunk(&fixture, &id, offset, CHUNK).await;
        offset += CHUNK;
    }
    let elapsed = started.elapsed();

    let path = fixture.root.join(format!("{id}.part"));
    let written = std::fs::read(&path).expect("read back");
    assert_eq!(written.len(), TOTAL, "file size must match");
    let actual = {
        let mut hasher = Sha256::new();
        hasher.update(&written);
        hex::encode(hasher.finalize())
    };
    assert_eq!(actual, digest, "digest must match after resume");

    println!(
        "1 GiB 传输：{:.1} 秒，{:.1} MiB/s（含 512 MiB 处断点续传）",
        elapsed.as_secs_f64(),
        (TOTAL as f64 / MIB as f64) / elapsed.as_secs_f64()
    );

    std::fs::remove_dir_all(&fixture.root).ok();
    let _ = (fixture.session, fixture.controller);
}

#[tokio::test]
async fn clipboard_works_in_both_directions() {
    let fixture = fixture();
    let uri = format!("/v1/clipboard?session={}", fixture.session);

    let response = fixture
        .app
        .clone()
        .oneshot(
            req(&fixture, "PUT", &uri)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"text":"from-host"}"#))
                .unwrap(),
        )
        .await
        .expect("put");
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let response = fixture
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri(&uri)
                .header("authorization", format!("Bearer {}", fixture.token))
                .header("x-er-device-id", fixture.controller.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("get");
    let body = json_body(response).await;
    assert_eq!(body["text"], "from-host");

    let response = fixture
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(&uri)
                .header("authorization", format!("Bearer {}", fixture.token))
                .header("x-er-device-id", fixture.controller.to_string())
                .header("content-type", "application/json")
                .body(Body::from(r#"{"text":"from-controller"}"#))
                .unwrap(),
        )
        .await
        .expect("put");
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let response = fixture
        .app
        .clone()
        .oneshot(req(&fixture, "GET", &uri).body(Body::empty()).unwrap())
        .await
        .expect("get");
    let body = json_body(response).await;
    assert_eq!(body["text"], "from-controller");
    std::fs::remove_dir_all(&fixture.root).ok();
}

#[tokio::test]
async fn every_traversal_attempt_is_rejected_and_nothing_is_written() {
    let fixture = fixture();
    let evil = [
        "../escape.txt",
        "..\\escape.txt",
        "/etc/passwd",
        "C:\\Windows\\system32\\evil.dll",
        "a/b.txt",
        "CON",
        "nul.txt",
        "....//x",
    ];

    for name in evil {
        let response = fixture
            .app
            .clone()
            .oneshot(
                req(&fixture, "POST", "/v1/files")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({ "name": name, "size": 4 }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .expect("create");
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "{name} must be rejected"
        );
    }

    let entries = std::fs::read_dir(&fixture.root)
        .map(|dir| dir.count())
        .unwrap_or(0);
    assert_eq!(entries, 0, "nothing may be written for rejected names");
    std::fs::remove_dir_all(&fixture.root).ok();
}
