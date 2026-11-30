//! 数据通道服务（P9-T1）：被控端在虚拟 IP 上监听的文件/剪贴板入口。
//!
//! 三个硬约束：
//! 1. 只监听虚拟网地址（绑什么地址由调用方决定，本 crate 不提供 0.0.0.0 默认）；
//! 2. 只接受同账号网段来源（`source_allowed`）；
//! 3. 只认会话级数据令牌（`dt1`），控制面令牌在这里无效。
//!
//! 本 crate 只做「入口 + 鉴权 + 配额」；文件与剪贴板的读写复用 `er-files` / `er-clipboard`（P9-T3）。

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use er_core::ids::{DeviceId, SessionId};
use er_proto::data_token;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

pub mod files;

/// 配额（控制面下发，服务端再校验一次，不信任客户端）。
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_clipboard_bytes: usize,
    /// 单文件上限（字节）。默认 16 GiB，与控制面下发一致。
    pub max_file_bytes: u64,
    /// 剪贴板是否允许写入。默认 **false**（只读）：需求要求默认只读。
    pub clipboard_writable: bool,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_clipboard_bytes: 512 * 1024,
            max_file_bytes: 16 * 1024 * 1024 * 1024,
            clipboard_writable: false,
        }
    }
}

/// 服务状态。
///
/// 这里的 `HashMap` 是**进程内**的，但**不是 R9 违规**：
/// 本服务跑在**被控端设备本机**（只听虚拟网），一个会话只有一台被控端、一个进程。
/// 多副本场景（控制面）才需要 Redis；数据通道不需要跨副本共享。
/// 进程重启会丢掉未完成的传输——这是可接受的（客户端按 offset 续传即可）。
#[derive(Clone)]
pub struct DataState {
    secrets: Arc<Mutex<HashMap<SessionId, Vec<u8>>>>,
    account_cidr: Arc<Option<(IpAddr, u8)>>,
    limits: Limits,
    clipboard: Arc<Mutex<ClipboardState>>,
    /// 文件传输存储；为 None 时文件接口返回 501（只开剪贴板的部署）。
    pub(crate) files: Option<crate::files::FileStore>,
    /// 审计回调（P9-T7）：被控端把它接到控制面的审计通道。
    pub(crate) audit_sink: Option<Arc<dyn Fn(FileAuditEvent) + Send + Sync>>,
}

/// 一条文件审计事件（**不记录内容**，只记元数据）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileAuditEvent {
    pub session: String,
    /// `upload` / `cancel` / `reject`。
    pub action: &'static str,
    pub name: String,
    pub size: u64,
    /// `ok` / 失败原因。
    pub result: String,
}

impl DataState {
    pub fn new(account_cidr: Option<(IpAddr, u8)>, limits: Limits) -> Self {
        Self {
            secrets: Arc::new(Mutex::new(HashMap::new())),
            account_cidr: Arc::new(account_cidr),
            limits,
            clipboard: Arc::new(Mutex::new(ClipboardState::default())),
            files: None,
            audit_sink: None,
        }
    }

    /// 接上审计回调（P9-T7）。
    pub fn with_audit(mut self, sink: Arc<dyn Fn(FileAuditEvent) + Send + Sync>) -> Self {
        self.audit_sink = Some(sink);
        self
    }

    /// 发一条审计事件（没有接回调时静默丢弃）。
    pub(crate) fn audit(&self, event: FileAuditEvent) {
        if let Some(sink) = self.audit_sink.as_ref() {
            sink(event);
        }
    }

    /// 打开文件传输，落盘到 `root`（沙箱根目录）。
    pub fn with_files(mut self, root: impl Into<std::path::PathBuf>) -> Self {
        self.files = Some(crate::files::FileStore::new(root));
        self
    }

    /// 注册会话密钥（被控端从 `/data-secret` 取回后注入）。
    pub fn register_session(&self, session: SessionId, secret: impl Into<Vec<u8>>) {
        if let Ok(mut map) = self.secrets.lock() {
            map.insert(session, secret.into());
        }
    }

    fn secret_for(&self, session: SessionId) -> Option<Vec<u8>> {
        self.secrets.lock().ok()?.get(&session).cloned()
    }

    /// 来源 IP 是否在账号网段内；未配置网段时只放行回环（本地自检）。
    pub fn source_allowed(&self, peer: IpAddr) -> bool {
        match self.account_cidr.as_ref() {
            Some((network, prefix)) => same_subnet(peer, *network, *prefix),
            None => peer.is_loopback(),
        }
    }
}

fn same_subnet(peer: IpAddr, network: IpAddr, prefix: u8) -> bool {
    match (peer, network) {
        (IpAddr::V4(peer), IpAddr::V4(net)) => {
            let mask = if prefix >= 32 {
                u32::MAX
            } else {
                !0u32 << (32 - prefix)
            };
            (u32::from(peer) & mask) == (u32::from(net) & mask)
        }
        (IpAddr::V6(peer), IpAddr::V6(net)) => {
            let peer = u128::from(peer);
            let net = u128::from(net);
            let mask = if prefix >= 128 {
                u128::MAX
            } else {
                !0u128 << (128 - prefix)
            };
            (peer & mask) == (net & mask)
        }
        _ => false,
    }
}

pub(crate) struct Caller {
    pub(crate) session: SessionId,
    pub(crate) device: DeviceId,
    /// 会话建立时谈定的权限位（来自被签名的数据令牌）。
    pub(crate) permissions: er_proto::capability::SessionPermissions,
    /// 这次请求是不是**主控端**发的。
    ///
    /// 文件方向靠它区分：`files_write` 管的是「主控端能不能往被控端写」，
    /// 被控端主动发给主控端属于下载方向，不受它限制。
    pub(crate) is_controller: bool,
}

fn authenticate(
    state: &DataState,
    headers: &HeaderMap,
) -> Result<Caller, (StatusCode, &'static str)> {
    let token = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or((StatusCode::UNAUTHORIZED, "missing data token"))?;
    let device = headers
        .get("x-er-device-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<DeviceId>().ok())
        .ok_or((StatusCode::UNAUTHORIZED, "missing device id"))?;

    // 先解析载荷拿会话 id，再取该会话的密钥验签。
    let session = token
        .split('.')
        .nth(1)
        .and_then(|payload| {
            use base64::Engine;
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(payload)
                .ok()
        })
        .and_then(|bytes| serde_json::from_slice::<data_token::DataToken>(&bytes).ok())
        .map(|claims| claims.session_id)
        .ok_or((StatusCode::UNAUTHORIZED, "malformed data token"))?;

    let secret = state
        .secret_for(session)
        .ok_or((StatusCode::UNAUTHORIZED, "unknown session"))?;
    let claims = data_token::verify(&secret, token, er_core::time::now_ms())
        .map_err(|_| (StatusCode::UNAUTHORIZED, "invalid data token"))?;
    if !claims.allows(device) {
        return Err((StatusCode::FORBIDDEN, "device is not part of this session"));
    }
    Ok(Caller {
        session,
        device,
        permissions: claims.permissions,
        is_controller: device == claims.controller_device_id,
    })
}

/// 剪贴板状态：内容 + 最后写入者（回环抑制用）。
#[derive(Debug, Default, Clone)]
pub struct ClipboardState {
    pub text: String,
    pub last_writer: Option<DeviceId>,
}

/// 剪贴板内容。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipboardBody {
    pub text: String,
}

#[derive(Debug, Deserialize)]
pub struct SessionQuery {
    pub session: String,
}

/// 组装路由。
pub fn router(state: DataState) -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/v1/clipboard", get(read_clipboard).put(write_clipboard))
        .route("/v1/files", axum::routing::post(crate::files::create))
        .route(
            "/v1/files/:id",
            get(crate::files::status).delete(crate::files::cancel),
        )
        .route(
            "/v1/files/:id/chunk",
            axum::routing::put(crate::files::append),
        )
        .with_state(state)
}

async fn read_clipboard(
    State(state): State<DataState>,
    headers: HeaderMap,
    Query(query): Query<SessionQuery>,
) -> Response {
    // 鉴权失败按具体原因返回：设备不属于本会话是 403，不是「没令牌」。
    let caller = match authenticate(&state, &headers) {
        Ok(caller) => caller,
        Err((status, message)) => return (status, message).into_response(),
    };
    if caller.session.to_string() != query.session {
        return (StatusCode::FORBIDDEN, "session mismatch").into_response();
    }
    // 按会话权限判定：用户在授权时没勾「剪贴板」，这里就不该给。
    if !caller.permissions.clipboard {
        return (
            StatusCode::FORBIDDEN,
            "clipboard is not granted to this session",
        )
            .into_response();
    }
    let text = state
        .clipboard
        .lock()
        .map(|value| value.text.clone())
        .unwrap_or_default();
    Json(ClipboardBody { text }).into_response()
}

async fn write_clipboard(
    State(state): State<DataState>,
    headers: HeaderMap,
    Query(query): Query<SessionQuery>,
    Json(body): Json<ClipboardBody>,
) -> Response {
    // 鉴权失败按具体原因返回：设备不属于本会话是 403，不是「没令牌」。
    let caller = match authenticate(&state, &headers) {
        Ok(caller) => caller,
        Err((status, message)) => return (status, message).into_response(),
    };
    if caller.session.to_string() != query.session {
        return (StatusCode::FORBIDDEN, "session mismatch").into_response();
    }
    if !caller.permissions.clipboard {
        return (
            StatusCode::FORBIDDEN,
            "clipboard is not granted to this session",
        )
            .into_response();
    }
    // 默认只读：写入要显式打开（需求 §2：剪贴板默认只读）。
    if !state.limits.clipboard_writable {
        return (StatusCode::FORBIDDEN, "clipboard is read-only").into_response();
    }
    // 超限直接拒，不截断（截断会让用户以为同步成功）。
    if body.text.len() > state.limits.max_clipboard_bytes {
        return (StatusCode::PAYLOAD_TOO_LARGE, "clipboard payload too large").into_response();
    }
    // 回环抑制（P9-T5）：同一台设备把刚收到的内容原样写回，直接吞掉。
    if let Ok(mut slot) = state.clipboard.lock() {
        if slot.last_writer == Some(caller.device) && slot.text == body.text {
            let mut response = StatusCode::NO_CONTENT.into_response();
            response.headers_mut().insert(
                "x-er-suppressed",
                // 静态字符串不可能非法；from_static 免掉一次 parse + expect。
                axum::http::HeaderValue::from_static("loopback"),
            );
            return response;
        }
        slot.text = body.text;
        slot.last_writer = Some(caller.device);
    }
    StatusCode::NO_CONTENT.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    const SECRET: &[u8] = b"er-data-test-secret-0123456789abcd";

    fn issue(session: SessionId, host: DeviceId, controller: DeviceId) -> String {
        // 测试辅助：默认把数据面的权限都打开，免得每个用例都要写一遍。
        // 「没给权限就该拒」由 clipboard_needs_the_session_permission 单独钉。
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
        .expect("issue");
        token
    }

    fn state(session: SessionId) -> DataState {
        let state = DataState::new(None, Limits::default());
        state.register_session(session, SECRET.to_vec());
        state
    }

    /// 允许写剪贴板的部署（默认只读，测试要显式打开）。
    fn writable_state(session: SessionId) -> DataState {
        let state = DataState::new(
            None,
            Limits {
                clipboard_writable: true,
                ..Limits::default()
            },
        );
        state.register_session(session, SECRET.to_vec());
        state
    }

    #[tokio::test]
    async fn healthz_needs_no_token() {
        let app = router(DataState::new(None, Limits::default()));
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/healthz")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn clipboard_requires_a_token() {
        let session = SessionId::generate();
        let app = router(state(session));
        let response = app
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/clipboard?session={session}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn a_participant_round_trips_text() {
        let session = SessionId::generate();
        let host = DeviceId::generate();
        let controller = DeviceId::generate();
        let token = issue(session, host, controller);
        let app = router(writable_state(session));

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/v1/clipboard?session={session}"))
                    .header("authorization", format!("Bearer {token}"))
                    .header("x-er-device-id", host.to_string())
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"text":"hello"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let response = app
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/clipboard?session={session}"))
                    .header("authorization", format!("Bearer {token}"))
                    .header("x-er-device-id", host.to_string())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn a_stranger_device_is_forbidden() {
        let session = SessionId::generate();
        let host = DeviceId::generate();
        let controller = DeviceId::generate();
        let token = issue(session, host, controller);
        let app = router(state(session));
        let response = app
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/clipboard?session={session}"))
                    .header("authorization", format!("Bearer {token}"))
                    .header("x-er-device-id", DeviceId::generate().to_string())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "body: {}",
            String::from_utf8_lossy(&body)
        );
    }

    #[tokio::test]
    async fn oversized_clipboard_is_rejected_not_truncated() {
        let session = SessionId::generate();
        let host = DeviceId::generate();
        let controller = DeviceId::generate();
        let token = issue(session, host, controller);
        let app = router(writable_state(session));
        let big = "x".repeat(600 * 1024);
        let response = app
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/v1/clipboard?session={session}"))
                    .header("authorization", format!("Bearer {token}"))
                    .header("x-er-device-id", host.to_string())
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({ "text": big }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn clipboard_is_read_only_by_default() {
        let session = SessionId::generate();
        let host = DeviceId::generate();
        let controller = DeviceId::generate();
        let token = issue(session, host, controller);
        let app = router(state(session));
        let response = app
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/v1/clipboard?session={session}"))
                    .header("authorization", format!("Bearer {token}"))
                    .header("x-er-device-id", host.to_string())
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"text":"x"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn writing_back_the_same_text_is_suppressed() {
        let session = SessionId::generate();
        let host = DeviceId::generate();
        let controller = DeviceId::generate();
        let token = issue(session, host, controller);
        let app = router(writable_state(session));

        // 设备 A 写入 "ping"。
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/v1/clipboard?session={session}"))
                    .header("authorization", format!("Bearer {token}"))
                    .header("x-er-device-id", host.to_string())
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"text":"ping"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(response.headers().get("x-er-suppressed").is_none());

        // 同一台设备把相同内容写回：吞掉（回环抑制）。
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/v1/clipboard?session={session}"))
                    .header("authorization", format!("Bearer {token}"))
                    .header("x-er-device-id", host.to_string())
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"text":"ping"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            response
                .headers()
                .get("x-er-suppressed")
                .map(|v| v.to_str().unwrap()),
            Some("loopback")
        );

        // 另一台设备写入同样内容：不抑制（是真正的同步，不是回环）。
        let response = app
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/v1/clipboard?session={session}"))
                    .header("authorization", format!("Bearer {token}"))
                    .header("x-er-device-id", controller.to_string())
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"text":"ping"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(response.headers().get("x-er-suppressed").is_none());
    }

    #[test]
    fn source_allowlist_respects_the_account_subnet() {
        let state = DataState::new(
            Some(("10.144.37.0".parse().unwrap(), 24)),
            Limits::default(),
        );
        assert!(state.source_allowed("10.144.37.9".parse().unwrap()));
        assert!(!state.source_allowed("10.144.38.9".parse().unwrap()));
        assert!(!state.source_allowed("192.168.1.1".parse().unwrap()));
    }

    #[test]
    fn without_a_subnet_only_loopback_is_allowed() {
        let state = DataState::new(None, Limits::default());
        assert!(state.source_allowed("127.0.0.1".parse().unwrap()));
        assert!(!state.source_allowed("10.144.37.9".parse().unwrap()));
    }

    /// 会话没给剪贴板权限时，数据面必须拒——这是「按会话授权」的落点。
    ///
    /// 以前令牌里不带权限位，数据服务只看服务端全局开关（`clipboard_writable`），
    /// 于是「授权时没勾剪贴板」的用户仍然能被对端读走剪贴板。
    #[tokio::test]
    async fn clipboard_needs_the_session_permission() {
        let session = SessionId::generate();
        let host = DeviceId::generate();
        let controller = DeviceId::generate();
        let state = DataState::new(None, Limits::default());
        state.register_session(session, SECRET.to_vec());

        // 令牌只给 video/audio，**不给 clipboard**。
        let (token, _) = data_token::issue(
            SECRET,
            session,
            host,
            controller,
            er_proto::capability::SessionPermissions {
                clipboard: false,
                ..Default::default()
            },
            er_core::time::now_ms() + 60_000,
            30_000,
        )
        .expect("issue");

        let app = router(state);
        let request = Request::builder()
            .uri(format!("/v1/clipboard?session={session}"))
            .header("authorization", format!("Bearer {token}"))
            .header("x-er-device-id", controller.to_string())
            .body(Body::empty())
            .expect("request");
        let response = app.oneshot(request).await.expect("response");
        assert_eq!(
            response.status(),
            StatusCode::FORBIDDEN,
            "没给剪贴板权限就不该读得到"
        );
    }
}
