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
use er_core::version::PROTOCOL_VERSION;
use er_proto::api::{
    CandidateDto, CandidateListDto, CandidateSubmitRequest, DeviceDto, DeviceRegisterRequest,
    DeviceRegisterResponse, DeviceUpdateRequest, ErrorBody, HealthDto, LoginRequest,
    RefreshRequest, RegisterRequest, RelayAllocation, RuntimeConfigDto, SessionApproveRequest,
    SessionCreateRequest, SessionDenyRequest, SessionDto, TokenPair, UserDto, VersionDto,
};
use er_proto::capability::Capabilities;
use er_proto::control::{SignalClientToServer, SignalServerToClient};
use er_proto::framing::{Frame, FrameKind};
use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

/// Hard ceiling for a decoded REST response body and a signalling payload.
pub const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
/// Default per-request timeout for every REST call.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);

const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const WS_WELCOME_TIMEOUT: Duration = Duration::from_secs(10);
/// No message of any kind for this long means the socket is dead.
const WS_SILENCE_TIMEOUT: Duration = Duration::from_secs(30);
/// How often the silence deadline is checked, independent of the heartbeat.
const WS_SILENCE_POLL: Duration = Duration::from_secs(5);
const WS_INITIAL_BACKOFF: Duration = Duration::from_millis(500);
const WS_MAX_BACKOFF: Duration = Duration::from_secs(30);
const WS_CHANNEL_CAPACITY: usize = 256;

/// Which credential a request must present.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Auth {
    /// Public endpoint (health, version, config, register, login, refresh).
    None,
    /// User-scoped endpoint, refreshable through the refresh token.
    Access,
    /// Device-scoped endpoint; requires the token issued at registration.
    Device,
}

/// HTTP client for the EasyRemote control plane.
#[derive(Debug, Clone)]
pub struct ControlClient {
    base_url: String,
    http: reqwest::Client,
    access_token: Option<String>,
    refresh_token: Option<String>,
    device_token: Option<String>,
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

    /// Create an account and adopt the returned token pair.
    pub async fn register(
        &mut self,
        email: &str,
        password: &str,
        display_name: &str,
    ) -> Result<TokenPair> {
        let request = RegisterRequest {
            email: email.to_string(),
            password: password.to_string(),
            display_name: display_name.to_string(),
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

    /// Exchange credentials for a fresh token pair.
    pub async fn login(&mut self, email: &str, password: &str) -> Result<TokenPair> {
        let request = LoginRequest {
            email: email.to_string(),
            password: password.to_string(),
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

    /// Every device owned by the authenticated user.
    pub async fn list_devices(&mut self) -> Result<Vec<DeviceDto>> {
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
        let mut builder = self
            .http
            .request(method, url)
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(token) = token {
            builder = builder.bearer_auth(token);
        }
        if let Some(value) = body {
            builder = builder.json(value);
        }
        builder.send().await.map_err(map_request_error)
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

type WsSocket = WebSocketStream<MaybeTlsStream<TcpStream>>;
type WsSink = SplitSink<WsSocket, Message>;

/// WebSocket signalling client.
///
/// events is a bounded stream of decoded server messages; send publishes
/// client messages. A background task owns the socket: it mirrors the server
/// heartbeat with Ping and reconnects with exponential backoff (500 ms..30 s)
/// after a transport error, a close, or 30 s of complete silence.
pub struct SignalClient {
    /// Server-to-client messages in arrival order.
    pub events: mpsc::Receiver<SignalServerToClient>,
    out_tx: mpsc::Sender<SignalClientToServer>,
    rtt_us: Arc<AtomicU64>,
    heartbeat_ms: Arc<AtomicU64>,
    task: Option<JoinHandle<()>>,
}

impl Drop for SignalClient {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl SignalClient {
    /// Connect to ws_url, authenticate with Hello and wait for Welcome.
    ///
    /// Errors are EasyRemoteError values: a rejected upgrade maps to
    /// AuthTokenInvalid/AuthForbidden, a fatal pre-welcome server error keeps
    /// its own code.
    pub async fn connect(
        ws_url: impl Into<String>,
        device_id: DeviceId,
        device_token: impl Into<String>,
    ) -> Result<Self> {
        let device_token = device_token.into();
        let ws_url = ws_url.into();
        let (socket, welcome) = dial(&ws_url, device_id, &device_token).await?;
        let heartbeat = welcome_heartbeat(&welcome);
        let heartbeat_ms = Arc::new(AtomicU64::new(heartbeat));
        let rtt_us = Arc::new(AtomicU64::new(0));
        let (event_tx, events) = mpsc::channel(WS_CHANNEL_CAPACITY);
        let (out_tx, out_rx) = mpsc::channel(WS_CHANNEL_CAPACITY);
        let _ = event_tx.send(welcome).await;
        let task = tokio::spawn(run_signal_loop(
            ws_url,
            device_id,
            device_token,
            event_tx,
            out_rx,
            Arc::clone(&rtt_us),
            Arc::clone(&heartbeat_ms),
            Some(socket),
        ));
        Ok(Self {
            events,
            out_tx,
            rtt_us,
            heartbeat_ms,
            task: Some(task),
        })
    }

    /// Queue one client message for the socket.
    pub async fn send(&self, message: SignalClientToServer) -> Result<()> {
        self.out_tx.send(message).await.map_err(|_| {
            EasyRemoteError::new(ErrorCode::InternalError, "signalling client is closed")
        })
    }

    /// Await the next server message; None once the event stream ended.
    pub async fn recv(&mut self) -> Option<SignalServerToClient> {
        self.events.recv().await
    }

    /// Non-blocking variant of recv.
    pub fn try_recv(
        &mut self,
    ) -> std::result::Result<SignalServerToClient, mpsc::error::TryRecvError> {
        self.events.try_recv()
    }

    /// Last measured Ping/Pong round trip in microseconds (0 until measured).
    pub fn rtt_us(&self) -> u64 {
        self.rtt_us.load(Ordering::Relaxed)
    }

    /// Heartbeat period currently advertised by the server.
    pub fn heartbeat_ms(&self) -> u64 {
        self.heartbeat_ms.load(Ordering::Relaxed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PumpExit {
    /// The stream is finished for good (Kicked, fatal error, caller gone).
    Terminal,
    /// Transport ended; reconnect.
    Disconnected,
}

async fn run_signal_loop(
    ws_url: String,
    device_id: DeviceId,
    device_token: String,
    event_tx: mpsc::Sender<SignalServerToClient>,
    mut out_rx: mpsc::Receiver<SignalClientToServer>,
    rtt_us: Arc<AtomicU64>,
    heartbeat_ms: Arc<AtomicU64>,
    first: Option<WsSocket>,
) {
    let mut socket = first;
    let mut backoff = WS_INITIAL_BACKOFF;
    loop {
        let ws = match socket.take() {
            Some(ws) => ws,
            None => match dial(&ws_url, device_id, &device_token).await {
                Ok((ws, welcome)) => {
                    heartbeat_ms.store(welcome_heartbeat(&welcome), Ordering::Relaxed);
                    if event_tx.send(welcome).await.is_err() {
                        return;
                    }
                    ws
                }
                Err(_) => {
                    tokio::time::sleep(backoff).await;
                    backoff = grow_backoff(backoff);
                    continue;
                }
            },
        };
        backoff = WS_INITIAL_BACKOFF;
        match pump(ws, &mut out_rx, &event_tx, &rtt_us, &heartbeat_ms).await {
            PumpExit::Terminal => return,
            PumpExit::Disconnected => {
                tokio::time::sleep(backoff).await;
                backoff = grow_backoff(backoff);
            }
        }
    }
}

async fn pump(
    ws: WsSocket,
    out_rx: &mut mpsc::Receiver<SignalClientToServer>,
    event_tx: &mpsc::Sender<SignalServerToClient>,
    rtt_us: &AtomicU64,
    heartbeat_ms: &AtomicU64,
) -> PumpExit {
    let (mut sink, mut stream) = ws.split();
    let interval_ms = heartbeat_ms.load(Ordering::Relaxed).max(1);
    let mut ticker = tokio::time::interval(Duration::from_millis(interval_ms));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticker.tick().await;
    let mut silence_ticker = tokio::time::interval(WS_SILENCE_POLL);
    silence_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    silence_ticker.tick().await;
    let mut last_rx = Instant::now();
    let mut nonce = 0u64;
    let mut pending: Option<(u64, Instant)> = None;
    loop {
        tokio::select! {
            outgoing = out_rx.recv() => {
                let message = match outgoing {
                    Some(message) => message,
                    None => return PumpExit::Terminal,
                };
                if !ws_send(&mut sink, &message).await {
                    return PumpExit::Disconnected;
                }
            }
            incoming = stream.next() => {
                match incoming {
                    Some(Ok(Message::Binary(bytes))) => {
                        last_rx = Instant::now();
                        let signal = match decode_signal(&bytes) {
                            Some(signal) => signal,
                            None => continue,
                        };
                        if let Some(exit) = dispatch_signal(signal, event_tx, rtt_us, &mut pending).await {
                            return exit;
                        }
                    }
                    Some(Ok(Message::Text(text))) => {
                        last_rx = Instant::now();
                        let signal = match decode_text(&text) {
                            Some(signal) => signal,
                            None => continue,
                        };
                        if let Some(exit) = dispatch_signal(signal, event_tx, rtt_us, &mut pending).await {
                            return exit;
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        last_rx = Instant::now();
                        if sink.send(Message::Pong(payload)).await.is_err() {
                            return PumpExit::Disconnected;
                        }
                    }
                    Some(Ok(Message::Pong(_))) => {
                        last_rx = Instant::now();
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                        return PumpExit::Disconnected;
                    }
                    Some(Ok(Message::Frame(_))) => {}
                }
            }
            _ = ticker.tick() => {
                nonce = nonce.wrapping_add(1);
                let ping = SignalClientToServer::Ping {
                    nonce,
                    sent_at_ms: unix_ms(),
                };
                if !ws_send(&mut sink, &ping).await {
                    return PumpExit::Disconnected;
                }
                pending = Some((nonce, Instant::now()));
            }
            _ = silence_ticker.tick() => {
                if last_rx.elapsed() >= WS_SILENCE_TIMEOUT {
                    return PumpExit::Disconnected;
                }
            }
        }
    }
}

async fn dispatch_signal(
    signal: SignalServerToClient,
    event_tx: &mpsc::Sender<SignalServerToClient>,
    rtt_us: &AtomicU64,
    pending: &mut Option<(u64, Instant)>,
) -> Option<PumpExit> {
    if let SignalServerToClient::Pong { nonce, .. } = &signal {
        if let Some((pending_nonce, sent_at)) = *pending {
            if pending_nonce == *nonce {
                let micros = u64::try_from(sent_at.elapsed().as_micros()).unwrap_or(u64::MAX);
                rtt_us.store(micros.max(1), Ordering::Relaxed);
                *pending = None;
            }
        }
    }
    let terminal = matches!(
        &signal,
        SignalServerToClient::Kicked { .. } | SignalServerToClient::Error { fatal: true, .. }
    );
    if event_tx.send(signal).await.is_err() {
        return Some(PumpExit::Terminal);
    }
    if terminal {
        Some(PumpExit::Terminal)
    } else {
        None
    }
}

fn welcome_heartbeat(welcome: &SignalServerToClient) -> u64 {
    match welcome {
        SignalServerToClient::Welcome { heartbeat_ms, .. } => (*heartbeat_ms).max(1),
        _ => 15_000,
    }
}

async fn dial(
    ws_url: &str,
    device_id: DeviceId,
    device_token: &str,
) -> Result<(WsSocket, SignalServerToClient)> {
    let mut request = ws_url.into_client_request().map_err(map_ws_error)?;
    let header = format!("Bearer {device_token}");
    let value = header.parse().map_err(|_| {
        EasyRemoteError::new(
            ErrorCode::AuthTokenInvalid,
            "device token is not a valid HTTP header value",
        )
    })?;
    request.headers_mut().insert("authorization", value);
    let (mut socket, _response) = tokio::time::timeout(WS_CONNECT_TIMEOUT, connect_async(request))
        .await
        .map_err(|_| {
            EasyRemoteError::new(ErrorCode::NetNoCandidatePair, "websocket connect timed out")
        })?
        .map_err(map_ws_error)?;
    let hello = SignalClientToServer::Hello {
        device_id,
        device_token: device_token.to_string(),
        protocol_version: PROTOCOL_VERSION,
    };
    let frame = Frame::json(FrameKind::Signal, &hello)?;
    socket
        .send(Message::Binary(frame.to_vec()))
        .await
        .map_err(map_ws_error)?;
    let deadline = Instant::now() + WS_WELCOME_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(EasyRemoteError::new(
                ErrorCode::NetNoCandidatePair,
                "timed out waiting for the welcome message",
            ));
        }
        let incoming = tokio::time::timeout(remaining, socket.next())
            .await
            .map_err(|_| {
                EasyRemoteError::new(
                    ErrorCode::NetNoCandidatePair,
                    "timed out waiting for the welcome message",
                )
            })?;
        match incoming {
            Some(Ok(Message::Binary(bytes))) => match decode_signal(&bytes) {
                Some(welcome @ SignalServerToClient::Welcome { .. }) => {
                    return Ok((socket, welcome))
                }
                Some(SignalServerToClient::Error {
                    code,
                    message,
                    fatal: true,
                }) => return Err(EasyRemoteError::new(code, message)),
                _ => continue,
            },
            Some(Ok(Message::Text(text))) => match decode_text(&text) {
                Some(welcome @ SignalServerToClient::Welcome { .. }) => {
                    return Ok((socket, welcome))
                }
                Some(SignalServerToClient::Error {
                    code,
                    message,
                    fatal: true,
                }) => return Err(EasyRemoteError::new(code, message)),
                _ => continue,
            },
            Some(Ok(Message::Ping(payload))) => {
                socket
                    .send(Message::Pong(payload))
                    .await
                    .map_err(map_ws_error)?;
            }
            Some(Ok(Message::Close(_))) | Some(Ok(Message::Frame(_))) => {
                return Err(EasyRemoteError::new(
                    ErrorCode::AuthTokenInvalid,
                    "websocket closed before the welcome message",
                ))
            }
            Some(Ok(Message::Pong(_))) => continue,
            Some(Err(err)) => return Err(map_ws_error(err)),
            None => {
                return Err(EasyRemoteError::new(
                    ErrorCode::AuthTokenInvalid,
                    "websocket closed before the welcome message",
                ))
            }
        }
    }
}

async fn ws_send(sink: &mut WsSink, message: &SignalClientToServer) -> bool {
    let frame = match Frame::json(FrameKind::Signal, message) {
        Ok(frame) => frame,
        Err(_) => return false,
    };
    sink.send(Message::Binary(frame.to_vec())).await.is_ok()
}

fn decode_signal(bytes: &[u8]) -> Option<SignalServerToClient> {
    if bytes.len() > MAX_RESPONSE_BYTES + er_proto::framing::HEADER_LEN {
        return None;
    }
    let frame = Frame::decode(Bytes::copy_from_slice(bytes)).ok()?;
    if frame.kind != FrameKind::Signal || frame.payload.len() > MAX_RESPONSE_BYTES {
        return None;
    }
    serde_json::from_slice(&frame.payload).ok()
}

fn decode_text(text: &str) -> Option<SignalServerToClient> {
    if text.len() > MAX_RESPONSE_BYTES {
        return None;
    }
    serde_json::from_str(text).ok()
}

fn map_ws_error(err: tokio_tungstenite::tungstenite::Error) -> EasyRemoteError {
    use tokio_tungstenite::tungstenite::Error as WsError;
    match err {
        WsError::Http(response) => {
            let status = response.status();
            let code = if status.as_u16() == 401 {
                ErrorCode::AuthTokenInvalid
            } else if status.as_u16() == 403 {
                ErrorCode::AuthForbidden
            } else {
                ErrorCode::NetNoCandidatePair
            };
            EasyRemoteError::new(
                code,
                format!("websocket upgrade was rejected with HTTP {status}"),
            )
        }
        WsError::Url(error) => {
            EasyRemoteError::new(ErrorCode::ConfigInvalid, "websocket URL is invalid")
                .with_detail(error.to_string())
        }
        other => EasyRemoteError::new(ErrorCode::NetNoCandidatePair, "websocket transport failure")
            .with_detail(other.to_string()),
    }
}

fn grow_backoff(current: Duration) -> Duration {
    let next = current.saturating_mul(2);
    if next > WS_MAX_BACKOFF {
        WS_MAX_BACKOFF
    } else {
        next
    }
}

fn unix_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(delta) => i64::try_from(delta.as_millis()).unwrap_or(i64::MAX),
        Err(_) => 0,
    }
}
