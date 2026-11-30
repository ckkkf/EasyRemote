//! 信令通道（从 `control.rs` 拆出，R3 单文件 ≤800 行）。
//!
//! 只做 WebSocket：Hello 握手、心跳对齐、断线重连（带上限的指数退避）、收帧分发。
//! REST 请求在父模块 `control` 里——两者共享的只有令牌与超时常量。

use bytes::Bytes;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::DeviceId;
use er_core::version::PROTOCOL_VERSION;
use er_proto::control::{SignalClientToServer, SignalServerToClient};
use er_proto::framing::{Frame, FrameKind};
use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

use super::MAX_RESPONSE_BYTES;

/// Which credential a request must present.
type WsSocket = WebSocketStream<MaybeTlsStream<TcpStream>>;
type WsSink = SplitSink<WsSocket, Message>;

const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const WS_WELCOME_TIMEOUT: Duration = Duration::from_secs(10);
/// No message of any kind for this long means the socket is dead.
const WS_SILENCE_TIMEOUT: Duration = Duration::from_secs(30);
/// How often the silence deadline is checked, independent of the heartbeat.
const WS_SILENCE_POLL: Duration = Duration::from_secs(5);
const WS_INITIAL_BACKOFF: Duration = Duration::from_millis(500);
const WS_MAX_BACKOFF: Duration = Duration::from_secs(30);
const WS_CHANNEL_CAPACITY: usize = 256;

/// 信令客户端。
///
/// events 是解码后服务端消息的有界流，send 发布客户端消息。
/// 后台任务独占 socket：镜像服务端心跳（Ping/Pong），传输错误、对端关闭或 30 秒完全静默后
/// 以 500ms..30s 的指数退避重连。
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
        let task = tokio::spawn(run_signal_loop(SignalLoopInput {
            ws_url,
            device_id,
            device_token,
            event_tx,
            out_rx,
            rtt_us: Arc::clone(&rtt_us),
            heartbeat_ms: Arc::clone(&heartbeat_ms),
            first: Some(socket),
        }));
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

/// 信令循环需要的全部输入。
///
/// 用结构体而不是 8 个参数（R3：参数超过 5 个就要收进配置结构体）。
/// 之前这里挂着 `TODO(N5)` 说「随 legacy 会话退役再改」——但 P12 把这个 crate
/// 从 legacy 里抽出来了，理由不再成立，所以直接改掉。
struct SignalLoopInput {
    ws_url: String,
    device_id: DeviceId,
    device_token: String,
    event_tx: mpsc::Sender<SignalServerToClient>,
    out_rx: mpsc::Receiver<SignalClientToServer>,
    rtt_us: Arc<AtomicU64>,
    heartbeat_ms: Arc<AtomicU64>,
    /// 调用方已经建好并完成握手的那条 socket；`None` 表示从零开始拨号。
    first: Option<WsSocket>,
}

async fn run_signal_loop(input: SignalLoopInput) {
    let SignalLoopInput {
        ws_url,
        device_id,
        device_token,
        event_tx,
        mut out_rx,
        rtt_us,
        heartbeat_ms,
        first,
    } = input;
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
    let request = build_upgrade_request(ws_url, device_token)?;
    let mut socket = connect_with_timeout(request).await?;
    send_hello(&mut socket, device_id, device_token).await?;
    let welcome = await_welcome(&mut socket).await?;
    Ok((socket, welcome))
}

/// 组装 WS 升级请求：URL + 设备令牌头。
fn build_upgrade_request(
    ws_url: &str,
    device_token: &str,
) -> Result<tokio_tungstenite::tungstenite::handshake::client::Request> {
    let mut request = ws_url.into_client_request().map_err(map_ws_error)?;
    let header = format!("Bearer {device_token}");
    let value = header.parse().map_err(|_| {
        EasyRemoteError::new(
            ErrorCode::AuthTokenInvalid,
            "device token is not a valid HTTP header value",
        )
    })?;
    request.headers_mut().insert("authorization", value);
    Ok(request)
}

/// 带超时地建立连接。
async fn connect_with_timeout(
    request: tokio_tungstenite::tungstenite::handshake::client::Request,
) -> Result<WsSocket> {
    let (socket, _response) = tokio::time::timeout(WS_CONNECT_TIMEOUT, connect_async(request))
        .await
        .map_err(|_| {
            EasyRemoteError::new(ErrorCode::NetNoCandidatePair, "websocket connect timed out")
        })?
        .map_err(map_ws_error)?;
    Ok(socket)
}

/// 发 Hello：必须是 `Frame::json(Signal, …)`，裸 JSON 会被服务端判 `bad frame magic`。
async fn send_hello(socket: &mut WsSocket, device_id: DeviceId, device_token: &str) -> Result<()> {
    let hello = SignalClientToServer::Hello {
        device_id,
        device_token: device_token.to_string(),
        protocol_version: PROTOCOL_VERSION,
    };
    let frame = Frame::json(FrameKind::Signal, &hello)?;
    socket
        .send(Message::Binary(frame.to_vec()))
        .await
        .map_err(map_ws_error)
}

/// 等 Welcome：期间要回 Pong、跳过无关帧、把致命 Error 转成失败。
///
/// 用「截止时间」而不是每次重新计时：否则一个一直发无关帧的对端能把重连卡死在这里。
async fn await_welcome(socket: &mut WsSocket) -> Result<SignalServerToClient> {
    let deadline = Instant::now() + WS_WELCOME_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(timeout_waiting_welcome());
        }
        let incoming = tokio::time::timeout(remaining, socket.next())
            .await
            .map_err(|_| timeout_waiting_welcome())?;
        match incoming {
            Some(Ok(Message::Binary(bytes))) => {
                if let Some(welcome) = interpret_welcome(decode_signal(&bytes))? {
                    return Ok(welcome);
                }
            }
            Some(Ok(Message::Text(text))) => {
                if let Some(welcome) = interpret_welcome(decode_text(&text))? {
                    return Ok(welcome);
                }
            }
            Some(Ok(Message::Ping(payload))) => {
                socket
                    .send(Message::Pong(payload))
                    .await
                    .map_err(map_ws_error)?;
            }
            Some(Ok(Message::Close(_))) | Some(Ok(Message::Frame(_))) => {
                return Err(closed_before_welcome());
            }
            Some(Ok(Message::Pong(_))) => continue,
            Some(Err(err)) => return Err(map_ws_error(err)),
            None => return Err(closed_before_welcome()),
        }
    }
}

/// 一帧解码结果怎么理解：Welcome 就是成功，致命 Error 就是失败，其余忽略。
fn interpret_welcome(
    decoded: Option<SignalServerToClient>,
) -> Result<Option<SignalServerToClient>> {
    match decoded {
        Some(welcome @ SignalServerToClient::Welcome { .. }) => Ok(Some(welcome)),
        Some(SignalServerToClient::Error {
            code,
            message,
            fatal: true,
        }) => Err(EasyRemoteError::new(code, message)),
        _ => Ok(None),
    }
}

fn timeout_waiting_welcome() -> EasyRemoteError {
    EasyRemoteError::new(
        ErrorCode::NetNoCandidatePair,
        "timed out waiting for the welcome message",
    )
}

fn closed_before_welcome() -> EasyRemoteError {
    EasyRemoteError::new(
        ErrorCode::AuthTokenInvalid,
        "websocket closed before the welcome message",
    )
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
