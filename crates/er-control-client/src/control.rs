//! Control-plane client: REST calls and the WebSocket signalling channel.
//!
//! The client owns one policy layer so callers cannot accidentally skip it:
//! * the access token authenticates user-scoped endpoints, the device token
//!   authenticates device-scoped endpoints (session creation, approval,
//!   candidates, relay allocation, signalling),
//! * a 401 on an access-token request triggers exactly one refresh and one
//!   replay; a failed refresh propagates the server code (ER-1002/ER-1003/
//!   ER-1004) instead of looping,
//! * every error body is decoded into an EasyRemoteError carrying the server
//!   code; a body without a code falls back to InternalError,
//! * response bodies are capped at MAX_RESPONSE_BYTES before parsing.
//!
//! The signalling client speaks the same Frame::Signal JSON contract as
//! er-server: it sends Hello first, mirrors the server heartbeat with
//! Ping/Pong, measures RTT, and reconnects with capped exponential backoff.

use bytes::Bytes;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::{DeviceId, SessionId};
use er_proto::api::{
    CandidateDto, CandidateListDto, CandidateSubmitRequest, DataChannelDto, DataSecretDto,
    DeviceDto, DeviceRegisterRequest, DeviceRegisterResponse, DeviceUpdateRequest, ErrorBody,
    HealthDto, LoginRequest, Page, RefreshRequest, RegisterRequest, RelayAllocation,
    RuntimeConfigDto, SessionApproveRequest, SessionCreateRequest, SessionDenyRequest, SessionDto,
    TokenPair, UserDto, VersionDto,
};
use er_proto::capability::Capabilities;
use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::time::Duration;

mod signal;

pub use signal::SignalClient;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Auth {
    /// Public endpoint (health, version, config, register, login, refresh).
    None,
    /// User-scoped endpoint, refreshable through the refresh token.
    Access,
    /// Device-scoped endpoint; requires the token issued at registration.
    Device,
}

/// Hard ceiling for a decoded REST response body and a signalling payload.
pub const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
/// Default per-request timeout for every REST call.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);

/// HTTP 客户端：控制面的 REST 调用。
///
/// 令牌策略集中在这里：用户域请求带 access token，401 时刷新一次并重放；设备域请求带 device token。
#[derive(Debug, Clone)]
pub struct ControlClient {
    base_url: String,
    http: reqwest::Client,
    access_token: Option<String>,
    refresh_token: Option<String>,
    device_token: Option<String>,
    /// 设备 id 与签名密钥（P2-T6）。两者都有时，设备令牌请求会被签名。
    ///
    /// 密钥只在**设备注册响应**里出现一次（`DeviceRegisterResponse.signing_key`），
    /// 调用方必须自己保管好再通过 [Self::set_signing_key] 交进来。
    signing: Option<DeviceSigning>,
    /// 设备指纹（P2-T7）。**与签名独立**：服务端可以只开指纹不开签名，
    /// 所以它不能塞进 [DeviceSigning]——那样只有配了密钥才会带指纹。
    fingerprint: Option<String>,
}

/// 设备签名材料。
///
/// `Debug` 手写而不用 derive：里面有一把密钥，派生出来的 Debug 会把它打进日志（R5）。
#[derive(Clone)]
struct DeviceSigning {
    device_id: String,
    signing_key: String,
}

impl std::fmt::Debug for DeviceSigning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 密钥不出现：只报「有没有配」。
        f.debug_struct("DeviceSigning")
            .field("device_id", &self.device_id)
            .field(
                "signing_key",
                &if self.signing_key.is_empty() {
                    "<unset>"
                } else {
                    "<set>"
                },
            )
            .finish()
    }
}

impl ControlClient {
    /// Build a client for base_url with the default 20 s timeout.
    pub fn new(base_url: impl Into<String>) -> Result<Self> {
        Self::with_timeout(base_url, DEFAULT_TIMEOUT)
    }

    /// Build a client with an explicit per-request timeout.
    pub fn with_timeout(base_url: impl Into<String>, timeout: Duration) -> Result<Self> {
        let base_url = base_url.into();
        let base_url = base_url.trim_end_matches('/').to_string();
        if base_url.is_empty() {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "control-plane base URL must not be empty",
            ));
        }
        if timeout.is_zero() {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "control-plane timeout must be greater than zero",
            ));
        }
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .user_agent(er_core::version::user_agent(
                &er_core::version::platform_tag(),
            ))
            .build()
            .map_err(|err| {
                EasyRemoteError::new(ErrorCode::InternalError, "failed to build the HTTP client")
                    .with_detail(err.to_string())
            })?;
        Ok(Self {
            base_url,
            http,
            access_token: None,
            refresh_token: None,
            device_token: None,
            signing: None,
            fingerprint: None,
        })
    }

    /// Configured base URL without a trailing slash.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Current access token, if any.
    pub fn access_token(&self) -> Option<&str> {
        self.access_token.as_deref()
    }

    /// Current refresh token, if any.
    pub fn refresh_token(&self) -> Option<&str> {
        self.refresh_token.as_deref()
    }

    /// Current device token, if any.
    pub fn device_token(&self) -> Option<&str> {
        self.device_token.as_deref()
    }

    /// Adopt a token pair returned by register, login or refresh.
    pub fn set_tokens(&mut self, pair: &TokenPair) {
        self.access_token = Some(pair.access_token.clone());
        self.refresh_token = Some(pair.refresh_token.clone());
    }

    /// Replace the access token only.
    pub fn set_access_token(&mut self, token: impl Into<String>) {
        self.access_token = Some(token.into());
    }

    /// Replace the refresh token only.
    pub fn set_refresh_token(&mut self, token: impl Into<String>) {
        self.refresh_token = Some(token.into());
    }

    /// Replace the device token only.
    pub fn set_device_token(&mut self, token: impl Into<String>) {
        self.device_token = Some(token.into());
    }

    /// 交出设备签名材料：设备注册响应里的 `signing_key` 与设备 id。
    ///
    /// 设置之后，**设备令牌**请求会带上 `X-ER-Signature`（P2-T6）。
    /// 用户令牌请求不签——服务端也只对设备令牌验签。
    ///
    /// 密钥只在注册响应里出现一次，丢了就得重新注册设备。
    pub fn set_signing_key(
        &mut self,
        device_id: impl Into<String>,
        signing_key: impl Into<String>,
    ) {
        self.signing = Some(DeviceSigning {
            device_id: device_id.into(),
            signing_key: signing_key.into(),
        });
    }

    /// 交出设备指纹（服务端开了 `require_fingerprint` 时必填）。
    ///
    /// 指纹由服务端在注册时算出并随 `DeviceDto.fingerprint` 下发，客户端存下来即可；
    /// 算法在 `er_proto::signature::fingerprint_of_public_key`，两端同一份。
    ///
    /// **与签名独立**：只开指纹、不开签名也是合法配置。
    pub fn set_fingerprint(&mut self, fingerprint: impl Into<String>) {
        self.fingerprint = Some(fingerprint.into());
    }

    /// Create an account and adopt the returned token pair.
    pub async fn register(
        &mut self,
        email: &str,
        password: &str,
        display_name: &str,
    ) -> Result<TokenPair> {
        let request = RegisterRequest {
            email: email.to_string(),
            username: None,
            password: password.to_string(),
            display_name: display_name.to_string(),
            // CLI 是过渡形态（P12 退役）：验证码由图形客户端处理。
            captcha_id: None,
            captcha_code: None,
        };
        let body = serde_json::to_value(&request)?;
        let pair: TokenPair = self
            .request_json(
                Method::POST,
                "/api/v1/auth/register",
                Auth::None,
                Some(&body),
            )
            .await?;
        self.set_tokens(&pair);
        Ok(pair)
    }

    /// Exchange credentials for a fresh token pair（邮箱或用户名都行）。
    pub async fn login(&mut self, identifier: &str, password: &str) -> Result<TokenPair> {
        let request = LoginRequest {
            identifier: identifier.to_string(),
            password: password.to_string(),
            captcha_id: None,
            captcha_code: None,
            device_hint: None,
        };
        let body = serde_json::to_value(&request)?;
        let pair: TokenPair = self
            .request_json(Method::POST, "/api/v1/auth/login", Auth::None, Some(&body))
            .await?;
        self.set_tokens(&pair);
        Ok(pair)
    }

    /// Rotate the refresh token and adopt the new pair.
    ///
    /// A failure carries the server code unchanged (ER-1002 expired,
    /// ER-1003 invalid, ER-1004 reuse); the token pair is left untouched so a
    /// caller can decide whether to re-authenticate.
    pub async fn refresh(&mut self) -> Result<TokenPair> {
        let refresh_token = self.refresh_token.clone().ok_or_else(|| {
            EasyRemoteError::new(ErrorCode::AuthTokenInvalid, "no refresh token is available")
        })?;
        let request = RefreshRequest { refresh_token };
        let body = serde_json::to_value(&request)?;
        let url = format!("{}/api/v1/auth/refresh", self.base_url);
        let response = self
            .http
            .post(url)
            .header(reqwest::header::ACCEPT, "application/json")
            .json(&body)
            .send()
            .await
            .map_err(map_request_error)?;
        let status = response.status();
        let bytes = read_body(response).await?;
        if !status.is_success() {
            return Err(parse_error_body(status, &bytes));
        }
        let pair: TokenPair = serde_json::from_slice(&bytes).map_err(|err| {
            EasyRemoteError::new(
                ErrorCode::InternalError,
                "control plane returned a malformed token pair",
            )
            .with_detail(err.to_string())
        })?;
        self.set_tokens(&pair);
        Ok(pair)
    }

    /// Current user profile (access token).
    pub async fn me(&mut self) -> Result<UserDto> {
        self.request_json(Method::GET, "/api/v1/me", Auth::Access, None)
            .await
    }

    /// Register this device and remember the returned one-time device token.
    pub async fn register_device(
        &mut self,
        name: &str,
        capabilities: Capabilities,
        public_key_b64: &str,
    ) -> Result<DeviceRegisterResponse> {
        let request = DeviceRegisterRequest {
            name: name.to_string(),
            capabilities,
            public_key: public_key_b64.to_string(),
            os_version: String::new(),
        };
        let body = serde_json::to_value(&request)?;
        let response: DeviceRegisterResponse = self
            .request_json(Method::POST, "/api/v1/devices", Auth::Access, Some(&body))
            .await?;
        self.device_token = Some(response.device_token.clone());
        Ok(response)
    }

    /// 取会话级数据通道令牌（P9-T2）。
    ///
    /// 拿到之后就能直接对 `er-data` 发请求（`Authorization: Bearer <dt1…>`）：
    /// 文件上传下载、剪贴板读写都走那条通道，不走控制面。
    /// **两个参与方都能取**；令牌绑会话与两端设备。
    pub async fn data_token(&mut self, session: SessionId) -> Result<DataChannelDto> {
        let path = format!("/api/v1/sessions/{session}/data-token");
        self.request_json(Method::GET, &path, Auth::Device, None)
            .await
    }

    /// 取会话级数据通道**密钥**（P9-T1）。
    ///
    /// **只有被控端能取**：它要在虚拟 IP 上验签数据令牌。主控端拿的是签名后的令牌，
    /// 不需要密钥。非被控端调用会拿到「会话不存在」（不泄露存在性）。
    pub async fn data_secret(&mut self, session: SessionId) -> Result<DataSecretDto> {
        let path = format!("/api/v1/sessions/{session}/data-secret");
        self.request_json(Method::GET, &path, Auth::Device, None)
            .await
    }

    /// 上报本进程的安全姿态（调试器 / 调试符号）。
    ///
    /// 服务端只写审计，不据此拦截——**姿态是线索，不是闸门**。
    /// 用设备令牌鉴权；没配设备令牌会返回「需要设备令牌」。
    pub async fn report_posture(&mut self, posture: er_proto::api::PostureRequest) -> Result<()> {
        let body = serde_json::to_value(posture)?;
        self.request_empty(
            Method::POST,
            "/api/v1/client/posture",
            Auth::Device,
            Some(&body),
        )
        .await
    }

    /// 一页设备（游标分页）；调用方通常只取 `items`。
    pub async fn list_devices(&mut self) -> Result<Page<DeviceDto>> {
        self.request_json(Method::GET, "/api/v1/devices", Auth::Access, None)
            .await
    }

    /// Rename a device or change its trust flag.
    pub async fn patch_device(
        &mut self,
        id: DeviceId,
        update: DeviceUpdateRequest,
    ) -> Result<DeviceDto> {
        let path = format!("/api/v1/devices/{id}");
        let body = serde_json::to_value(&update)?;
        self.request_json(Method::PATCH, &path, Auth::Access, Some(&body))
            .await
    }

    /// Remove a device; the server disconnects any live socket for it.
    pub async fn delete_device(&mut self, id: DeviceId) -> Result<()> {
        let path = format!("/api/v1/devices/{id}");
        self.request_empty(Method::DELETE, &path, Auth::Access, None)
            .await
    }

    /// 取用被控端当前的一次性连接 PIN（G14：主控端不再要求用户手输）。
    ///
    /// 服务端只把 PIN 发给**同账号**的调用方，且 PIN 有短 TTL、被控端可随时重发。
    /// 返回 `None` 表示被控端没开 PIN（免密策略），这时 `approve_session` 传 `None` 即可。
    pub async fn fetch_device_pin(
        &mut self,
        id: DeviceId,
    ) -> Result<Option<er_proto::api::DevicePinDto>> {
        let path = format!("/api/v1/devices/{id}/pin");
        match self
            .request_json::<er_proto::api::DevicePinDto>(Method::GET, &path, Auth::Access, None)
            .await
        {
            Ok(pin) => Ok(Some(pin)),
            // 404 表示「没有有效 PIN」，不是错误——免密策略下这是正常路径。
            Err(err) if err.code == er_core::error::ErrorCode::DevicePinMissing => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// Ask a host device to start a session. Requires the controller device
    /// token, because the server records which device initiated the request.
    pub async fn create_session(&mut self, request: SessionCreateRequest) -> Result<SessionDto> {
        let body = serde_json::to_value(&request)?;
        self.request_json(Method::POST, "/api/v1/sessions", Auth::Device, Some(&body))
            .await
    }

    /// Fetch one session visible to the caller.
    pub async fn get_session(&mut self, id: SessionId) -> Result<SessionDto> {
        let path = format!("/api/v1/sessions/{id}");
        self.request_json(Method::GET, &path, Auth::Access, None)
            .await
    }

    /// Host approval. Requires the host device token; the PIN is optional.
    pub async fn approve_session(
        &mut self,
        id: SessionId,
        pin: Option<String>,
    ) -> Result<SessionDto> {
        let path = format!("/api/v1/sessions/{id}/approve");
        let request = SessionApproveRequest { pin };
        let body = serde_json::to_value(&request)?;
        self.request_json(Method::POST, &path, Auth::Device, Some(&body))
            .await
    }

    /// Host refusal with a human readable reason.
    pub async fn deny_session(&mut self, id: SessionId, reason: &str) -> Result<SessionDto> {
        let path = format!("/api/v1/sessions/{id}/deny");
        let request = SessionDenyRequest {
            reason: reason.to_string(),
        };
        let body = serde_json::to_value(&request)?;
        self.request_json(Method::POST, &path, Auth::Device, Some(&body))
            .await
    }

    /// End a session from either side; ending twice is idempotent server-side.
    pub async fn end_session(
        &mut self,
        id: SessionId,
        reason: Option<String>,
    ) -> Result<SessionDto> {
        let path = format!("/api/v1/sessions/{id}/end");
        let body = serde_json::json!({ "reason": reason });
        self.request_json(Method::POST, &path, Auth::Device, Some(&body))
            .await
    }

    /// Publish candidates and receive the merged list.
    pub async fn submit_candidates(
        &mut self,
        id: SessionId,
        candidates: Vec<CandidateDto>,
    ) -> Result<CandidateListDto> {
        let path = format!("/api/v1/sessions/{id}/candidates");
        let request = CandidateSubmitRequest { candidates };
        let body = serde_json::to_value(&request)?;
        self.request_json(Method::POST, &path, Auth::Device, Some(&body))
            .await
    }

    /// Read the candidates exchanged so far for a session.
    pub async fn list_candidates(&mut self, id: SessionId) -> Result<CandidateListDto> {
        let path = format!("/api/v1/sessions/{id}/candidates");
        self.request_json(Method::GET, &path, Auth::Access, None)
            .await
    }

    /// Allocate a relay tag for an approved session (device token).
    pub async fn allocate_relay(&mut self, id: SessionId) -> Result<RelayAllocation> {
        let path = format!("/api/v1/sessions/{id}/relay");
        self.request_json(Method::POST, &path, Auth::Device, None)
            .await
    }

    /// Runtime limits advertised by the server.
    pub async fn runtime_config(&mut self) -> Result<RuntimeConfigDto> {
        self.request_json(Method::GET, "/api/v1/config", Auth::None, None)
            .await
    }

    /// Version advertisement for clients and auto-update.
    pub async fn version(&mut self) -> Result<VersionDto> {
        self.request_json(Method::GET, "/api/v1/version", Auth::None, None)
            .await
    }

    /// Liveness and database readiness.
    pub async fn health(&mut self) -> Result<HealthDto> {
        self.request_json(Method::GET, "/api/v1/healthz", Auth::None, None)
            .await
    }

    fn token_for(&self, auth: Auth) -> Result<Option<String>> {
        match auth {
            Auth::None => Ok(None),
            Auth::Access => match &self.access_token {
                Some(token) => Ok(Some(token.clone())),
                None => Err(EasyRemoteError::new(
                    ErrorCode::AuthTokenInvalid,
                    "no access token is set",
                )),
            },
            Auth::Device => match &self.device_token {
                Some(token) => Ok(Some(token.clone())),
                None => Err(EasyRemoteError::new(
                    ErrorCode::AuthForbidden,
                    "this endpoint requires a device token",
                )),
            },
        }
    }

    async fn request_json<T: DeserializeOwned>(
        &mut self,
        method: Method,
        path: &str,
        auth: Auth,
        body: Option<&Value>,
    ) -> Result<T> {
        let (status, bytes) = self.execute(method, path, auth, body).await?;
        if !status.is_success() {
            return Err(parse_error_body(status, &bytes));
        }
        serde_json::from_slice(&bytes).map_err(|err| {
            EasyRemoteError::new(
                ErrorCode::InternalError,
                "control plane returned a malformed JSON body",
            )
            .with_detail(err.to_string())
        })
    }

    async fn request_empty(
        &mut self,
        method: Method,
        path: &str,
        auth: Auth,
        body: Option<&Value>,
    ) -> Result<()> {
        let (status, bytes) = self.execute(method, path, auth, body).await?;
        if !status.is_success() {
            return Err(parse_error_body(status, &bytes));
        }
        Ok(())
    }

    /// Send one logical request, refreshing and replaying at most once on 401.
    async fn execute(
        &mut self,
        method: Method,
        path: &str,
        auth: Auth,
        body: Option<&Value>,
    ) -> Result<(StatusCode, Bytes)> {
        let mut refreshed = false;
        loop {
            let token = self.token_for(auth)?;
            let response = self
                .send_once(method.clone(), path, token.as_deref(), body)
                .await?;
            let status = response.status();
            if status == StatusCode::UNAUTHORIZED
                && auth == Auth::Access
                && !refreshed
                && self.refresh_token.is_some()
            {
                self.refresh().await?;
                refreshed = true;
                continue;
            }
            let bytes = read_body(response).await?;
            return Ok((status, bytes));
        }
    }

    async fn send_once(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<&Value>,
    ) -> Result<reqwest::Response> {
        let url = format!("{}{}", self.base_url, path);
        // 自己序列化而不是用 `.json()`：签名覆盖的是**实际发出去的字节**，
        // 交给 reqwest 内部序列化就没法保证两者一致。
        let payload = match body {
            Some(value) => Some(serde_json::to_vec(value).map_err(|err| {
                EasyRemoteError::new(ErrorCode::InternalError, "cannot encode the request body")
                    .with_detail(err.to_string())
            })?),
            None => None,
        };
        let mut builder = self
            .http
            .request(method.clone(), url)
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(token) = token {
            builder = builder.bearer_auth(token);
        }
        if let Some(bytes) = payload.as_deref() {
            builder = builder
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(bytes.to_vec());
        }
        // 只对**设备令牌**请求加这两样：服务端的检查也只走设备令牌那条分支。
        if Self::signs_device_token(token) {
            if let Some(signing) = self.signing.as_ref() {
                if !signing.signing_key.is_empty() && !signing.device_id.is_empty() {
                    builder = builder.header(
                        er_proto::signature::SIGNATURE_HEADER,
                        self.signature_header(
                            signing,
                            method.as_str(),
                            path,
                            payload.as_deref().unwrap_or(&[]),
                        ),
                    );
                }
            }
            // 指纹与签名**独立**：服务端可以只开指纹。以前把它塞在签名分支里，
            // 于是「只开指纹」的部署每个请求都会被拒——客户端根本没带那个头。
            if let Some(fingerprint) = self.fingerprint.as_ref() {
                builder =
                    builder.header(er_proto::signature::FINGERPRINT_HEADER, fingerprint.clone());
            }
        }
        builder.send().await.map_err(map_request_error)
    }

    /// 这次请求要不要签名。
    ///
    /// 抽成独立函数是为了能直接测：这是个「签错了会 401、漏签也会 401」的判定，
    /// 藏在 `send_once` 里只能靠起一个 HTTP 服务端才测得到。
    fn signs_device_token(token: Option<&str>) -> bool {
        token.is_some_and(|value| value.starts_with(er_proto::signature::DEVICE_TOKEN_PREFIX))
    }

    /// 算一次签名头（`v1.<did>.<ts>.<nonce>.<mac>`）。
    fn signature_header(
        &self,
        signing: &DeviceSigning,
        method: &str,
        path: &str,
        body: &[u8],
    ) -> String {
        er_proto::signature::sign(
            &signing.signing_key,
            &signing.device_id,
            method,
            path,
            body,
            er_core::time::now_ms(),
            &er_proto::signature::fresh_nonce(),
        )
    }
}

fn body_too_large() -> EasyRemoteError {
    EasyRemoteError::new(
        ErrorCode::NetMtuExceeded,
        "control-plane response exceeds the 1 MiB limit",
    )
}

fn map_request_error(err: reqwest::Error) -> EasyRemoteError {
    if err.is_timeout() {
        EasyRemoteError::new(ErrorCode::InternalError, "control-plane request timed out")
            .with_detail(err.to_string())
    } else {
        EasyRemoteError::new(
            ErrorCode::NetNoCandidatePair,
            "cannot reach the control plane",
        )
        .with_detail(err.to_string())
    }
}

async fn read_body(mut response: reqwest::Response) -> Result<Bytes> {
    if let Some(length) = response.content_length() {
        if length > MAX_RESPONSE_BYTES as u64 {
            return Err(body_too_large());
        }
    }
    let mut out = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(map_request_error)? {
        if out.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
            return Err(body_too_large());
        }
        out.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(out))
}

fn parse_error_body(status: StatusCode, bytes: &[u8]) -> EasyRemoteError {
    if let Ok(body) = serde_json::from_slice::<ErrorBody>(bytes) {
        let mut error = EasyRemoteError::new(body.code, body.message);
        error.detail = body.detail;
        return error;
    }
    let snippet: String = String::from_utf8_lossy(bytes).chars().take(200).collect();
    EasyRemoteError::new(
        ErrorCode::InternalError,
        format!("control plane returned HTTP {status} without an error body"),
    )
    .with_detail(snippet)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 签出来的头服务端解析得回来（用真客户端算，不是手拼字符串）。
    #[test]
    fn a_configured_key_produces_a_parseable_header() {
        let client = ControlClient::new("http://127.0.0.1:1").expect("client");
        let signing = DeviceSigning {
            device_id: "dev_abc".to_string(),
            signing_key: "sk_test_key".to_string(),
        };
        let header = client.signature_header(&signing, "GET", "/api/v1/health", b"");
        let parsed = er_proto::signature::parse_header(&header).expect("parse");
        assert_eq!(parsed.device_id, "dev_abc");
        assert_eq!(parsed.mac.len(), 32);
    }

    /// 只有**设备令牌**才签名：服务端的验签也只走那条分支。
    #[test]
    fn only_device_tokens_are_signed() {
        assert!(ControlClient::signs_device_token(Some("erd_abc")));
        assert!(!ControlClient::signs_device_token(Some("at_user_token")));
        assert!(!ControlClient::signs_device_token(None));
    }
    /// `Debug` 不能把签名密钥打出来（R5）。
    #[test]
    fn debug_does_not_leak_the_signing_key() {
        let signing = DeviceSigning {
            device_id: "dev_abc".to_string(),
            signing_key: "sk_super_secret".to_string(),
        };
        let rendered = format!("{signing:?}");
        assert!(
            !rendered.contains("sk_super_secret"),
            "密钥不能出现在 Debug 里：{rendered}"
        );
        assert!(rendered.contains("<set>"), "但要能看出配了没有");
    }

    /// 起一个只说一句的 HTTP 服务：记录收到的请求原文，返回预设响应。
    async fn one_shot_server(
        status_line: &'static str,
        body: &'static str,
    ) -> (String, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let handle = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut raw = vec![0u8; 8192];
            let read = socket.read(&mut raw).await.expect("read");
            let request = String::from_utf8_lossy(&raw[..read]).to_string();
            let response = format!(
                "{status_line}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.expect("write");
            request
        });
        (format!("http://{addr}"), handle)
    }

    /// **线路层**：签好的头真的发出去了。
    ///
    /// 前面几条用例证明「算出来的头服务端能解析」；这条证明 `send_once`
    /// 确实把它挂到了请求上——两件事分开验，缺一条就有一半没测到。
    #[tokio::test]
    async fn the_signature_header_actually_goes_out_on_the_wire() {
        let (base_url, server) = one_shot_server(
            "HTTP/1.1 200 OK",
            r#"{"id":"00000000-0000-0000-0000-000000000000","state":"pending"}"#,
        )
        .await;
        let mut client = ControlClient::new(base_url).expect("client");
        client.set_device_token("erd_wire_token");
        client.set_signing_key("dev_wire", "sk_wire_key");
        // 只要请求发出去就行；返回体解析失败也不算这条用例的失败点。
        let _ = client
            .create_session(er_proto::api::SessionCreateRequest {
                target_device_id: DeviceId::generate(),
                mode: er_proto::api::SessionMode::Control,
                reason: None,
                permissions: None,
            })
            .await;
        let raw = server.await.expect("server");
        let lower = raw.to_ascii_lowercase();
        assert!(
            lower.contains("x-er-signature:"),
            "设备令牌请求必须带签名头，实际收到：{raw}"
        );
        // 头里的值必须能解析——不能是空串或拼错格式。
        let value = raw
            .lines()
            .find(|line| line.to_ascii_lowercase().starts_with("x-er-signature:"))
            .and_then(|line| line.split_once(':'))
            .map(|(_, value)| value.trim())
            .expect("signature line");
        let parsed = er_proto::signature::parse_header(value).expect("parse");
        assert_eq!(parsed.device_id, "dev_wire");
    }

    /// 姿态上报：真的发出去、用设备令牌、body 带两个字段。
    #[tokio::test]
    async fn posture_is_reported_with_the_device_token() {
        let (base_url, server) = one_shot_server("HTTP/1.1 204 No Content", "").await;
        let mut client = ControlClient::new(base_url).expect("client");
        client.set_device_token("erd_posture_token");
        client
            .report_posture(er_proto::api::PostureRequest {
                debugger_attached: true,
                debug_symbols: false,
            })
            .await
            .expect("report");
        let raw = server.await.expect("server");
        assert!(raw.starts_with("POST /api/v1/client/posture"), "{raw}");
        assert!(
            raw.to_ascii_lowercase()
                .contains("bearer erd_posture_token"),
            "{raw}"
        );
        assert!(raw.contains("\"debugger_attached\":true"), "{raw}");
        assert!(raw.contains("\"debug_symbols\":false"), "{raw}");
    }

    /// 数据面令牌：真的发 GET、用设备令牌、路径带会话 id。
    #[tokio::test]
    async fn the_data_token_is_fetched_over_the_device_channel() {
        let body = r#"{"token":"dt1.abc.def","port":3479,"expires_at":1,
            "max_file_bytes":100,"max_clipboard_bytes":10,"max_concurrent_transfers":2}"#;
        let (base_url, server) = one_shot_server("HTTP/1.1 200 OK", body).await;
        let mut client = ControlClient::new(base_url).expect("client");
        client.set_device_token("erd_data_token");
        let session = SessionId::generate();
        let channel = client.data_token(session).await.expect("data token");
        assert_eq!(channel.token, "dt1.abc.def");
        assert_eq!(channel.port, 3479);
        let raw = server.await.expect("server");
        assert!(
            raw.starts_with(&format!("GET /api/v1/sessions/{session}/data-token")),
            "{raw}"
        );
        assert!(
            raw.to_ascii_lowercase().contains("bearer erd_data_token"),
            "{raw}"
        );
    }

    /// 数据面密钥走的是另一个端点——别把两者搞混（只有被控端能取密钥）。
    #[tokio::test]
    async fn the_data_secret_uses_its_own_endpoint() {
        let body = r#"{"secret":"s3cret","port":3479,"expires_at":1}"#;
        let (base_url, server) = one_shot_server("HTTP/1.1 200 OK", body).await;
        let mut client = ControlClient::new(base_url).expect("client");
        client.set_device_token("erd_data_token");
        let session = SessionId::generate();
        let secret = client.data_secret(session).await.expect("data secret");
        assert_eq!(secret.secret, "s3cret");
        let raw = server.await.expect("server");
        assert!(
            raw.starts_with(&format!("GET /api/v1/sessions/{session}/data-secret")),
            "{raw}"
        );
    }
}
