//! WebSocket signalling channel.
//!
//! Authentication is performed from the Authorization header during the HTTP
//! upgrade, then re-asserted by the first Hello message. Every payload is a
//! framing::Frame of kind Signal carrying JSON from er_proto::control.

use crate::auth;
use crate::db::{self, DeviceRecord};
use crate::error::ApiError;
use crate::service::{self, record_audit};
use crate::state::AppState;
use crate::util::now_ms;
use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use er_core::error::{EasyRemoteError, ErrorCode};
use er_core::ids::{DeviceId, UserId};
use er_core::version::{is_compatible, PROTOCOL_VERSION};
use er_proto::control::{SignalClientToServer, SignalServerToClient};
use er_proto::framing::{Frame, FrameKind};
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use std::time::Duration;

type WsSink = SplitSink<WebSocket, Message>;

/// How long a fresh socket may take to send Hello.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

/// HTTP entry point: auth, upgrade, then serve.
///
/// Browsers cannot attach headers to a WebSocket upgrade, so the console
/// authenticates in the Hello message instead. That header-less path is only
/// open to the configured console origins; every other client keeps the
/// header-based handshake it already used.
pub async fn handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if headers.contains_key(axum::http::header::ORIGIN)
        && !headers.contains_key(axum::http::header::AUTHORIZATION)
    {
        if !origin_allowed(&state, &headers) {
            return ApiError::new(
                ErrorCode::AuthForbidden,
                "origin is not allowed on the signalling socket",
            )
            .into_response();
        }
        return ws.on_upgrade(move |socket| serve(state, None, socket));
    }
    match auth::authenticate(&state, &headers).await {
        Ok(auth_ctx) => match auth_ctx.device {
            Some(device) => {
                let user_id = auth_ctx.user.id;
                ws.on_upgrade(move |socket| serve(state, Some((device, user_id)), socket))
            }
            None => ApiError::new(
                ErrorCode::AuthForbidden,
                "the signalling socket requires a device token",
            )
            .into_response(),
        },
        Err(err) => ApiError::from(err).into_response(),
    }
}

/// Only a configured console origin may skip the Authorization header.
///
/// A request without Origin keeps the header-based handshake, so command-line
/// agents and tests are unaffected; browsers always send Origin, and a page
/// from an unlisted origin must not be able to open the socket.
pub(crate) fn origin_allowed(state: &AppState, headers: &HeaderMap) -> bool {
    match headers.get(axum::http::header::ORIGIN) {
        None => false,
        Some(value) => match value.to_str() {
            Ok(origin) => state
                .config
                .cors_origins
                .iter()
                .any(|allowed| allowed == origin),
            Err(_) => false,
        },
    }
}

enum Inbound {
    Signal(SignalClientToServer),
    Ignored,
    Closed,
    Invalid(String),
}

fn decode_inbound(message: Message) -> Inbound {
    match message {
        Message::Binary(bytes) => {
            let frame = match Frame::decode(Bytes::from(bytes)) {
                Ok(frame) => frame,
                Err(err) => return Inbound::Invalid(err.message),
            };
            if frame.kind != FrameKind::Signal {
                return Inbound::Invalid("expected a Signal frame".to_string());
            }
            match serde_json::from_slice(&frame.payload) {
                Ok(signal) => Inbound::Signal(signal),
                Err(err) => Inbound::Invalid(err.to_string()),
            }
        }
        Message::Text(text) => match serde_json::from_str(&text) {
            Ok(signal) => Inbound::Signal(signal),
            Err(err) => Inbound::Invalid(err.to_string()),
        },
        Message::Close(_) => Inbound::Closed,
        _ => Inbound::Ignored,
    }
}

async fn send_signal(sink: &mut WsSink, message: &SignalServerToClient) -> bool {
    let frame = match Frame::json(FrameKind::Signal, message) {
        Ok(frame) => frame,
        Err(err) => {
            tracing::error!(error = %err, "failed to encode signal message");
            return false;
        }
    };
    sink.send(Message::Binary(frame.to_vec())).await.is_ok()
}

async fn send_error(sink: &mut WsSink, code: ErrorCode, message: &str, fatal: bool) {
    let signal = SignalServerToClient::Error {
        code,
        message: message.to_string(),
        fatal,
    };
    let _ = send_signal(sink, &signal).await;
}

async fn serve(state: AppState, authenticated: Option<(DeviceRecord, UserId)>, socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();

    let Some((claimed_device, claimed_token, protocol_version)) =
        await_hello(&mut sink, &mut stream).await
    else {
        let _ = sink.close().await;
        return;
    };

    if !is_compatible(protocol_version) {
        fail(
            &mut sink,
            ErrorCode::SessionVersionMismatch,
            "unsupported protocol version",
        )
        .await;
        return;
    }

    let (device, user_id) =
        match resolve_device(&state, authenticated, claimed_device, &claimed_token).await {
            Ok(pair) => pair,
            Err((code, message)) => {
                fail(&mut sink, code, &message).await;
                return;
            }
        };

    let mut registration = register_presence(&state, &device, user_id).await;
    let generation = registration.generation;
    if !announce(&state, &mut sink, &device, user_id).await {
        state.hub.unregister_generation(device.id, generation);
        return;
    }

    run_socket_loop(&state, &device, &mut sink, &mut stream, &mut registration).await;
    teardown(&state, &device, user_id, generation, &mut sink).await;
}

/// 发一条致命错误并关闭 socket（之前这段在 `serve` 里重复了 8 次）。
async fn fail(sink: &mut WsSink, code: ErrorCode, message: &str) {
    send_error(sink, code, message, true).await;
    let _ = sink.close().await;
}

/// 等第一条 Hello；超时或对端关闭返回 None。
async fn await_hello(
    sink: &mut WsSink,
    stream: &mut SplitStream<WebSocket>,
) -> Option<(DeviceId, String, u16)> {
    let handshake = tokio::time::timeout(HELLO_TIMEOUT, async {
        loop {
            match stream.next().await {
                Some(Ok(message)) => match decode_inbound(message) {
                    Inbound::Signal(SignalClientToServer::Hello {
                        device_id,
                        device_token,
                        protocol_version,
                    }) => return Some((device_id, device_token, protocol_version)),
                    Inbound::Signal(_) => continue,
                    Inbound::Invalid(reason) => {
                        send_error(sink, crate::error::BAD_REQUEST, &reason, false).await;
                    }
                    Inbound::Ignored => continue,
                    Inbound::Closed => return None,
                },
                Some(Err(err)) => {
                    tracing::debug!(error = %err, "websocket read failed during handshake");
                    return None;
                }
                None => return None,
            }
        }
    })
    .await;

    match handshake {
        Ok(Some(values)) => Some(values),
        Ok(None) => {
            fail(sink, ErrorCode::AuthTokenInvalid, "hello message required").await;
            None
        }
        Err(_) => {
            fail(sink, ErrorCode::AuthTokenInvalid, "hello message timed out").await;
            None
        }
    }
}

/// 把 Hello 里的身份换成设备记录。
///
/// 带升级头时设备已经鉴权过，Hello 只是「再断言一次同一身份」；
/// 浏览器路径没有头，Hello 的令牌就是凭证。两条路都必须验签。
async fn resolve_device(
    state: &AppState,
    authenticated: Option<(DeviceRecord, UserId)>,
    claimed_device: DeviceId,
    claimed_token: &str,
) -> Result<(DeviceRecord, UserId), (ErrorCode, String)> {
    let verified = match authenticated {
        Some((device, user_id)) => {
            if claimed_device != device.id {
                return Err((
                    ErrorCode::AuthTokenInvalid,
                    "hello device does not match the authenticated device".to_string(),
                ));
            }
            match auth::verify_device_token(state, claimed_device, claimed_token).await {
                Ok(verified) if verified.id == device.id => (device, user_id),
                Ok(_) => {
                    return Err((
                        ErrorCode::SessionPermissionDenied,
                        "device mismatch".to_string(),
                    ))
                }
                Err(err) => return Err((err.code, err.message)),
            }
        }
        None => match auth::verify_device_token(state, claimed_device, claimed_token).await {
            Ok(verified) => {
                let user_id = verified.user_id;
                (verified, user_id)
            }
            Err(err) => return Err((err.code, err.message)),
        },
    };
    Ok(verified)
}

/// 注册到本副本 hub 并写在线状态。
async fn register_presence(
    state: &AppState,
    device: &DeviceRecord,
    user_id: UserId,
) -> crate::hub::ClientRegistration {
    let registration = state.hub.register(device.id, user_id);
    // presence 权威视图在 Redis：连接建立即写入，心跳与断开时续期/清除。
    state.mark_presence(device.id, user_id, true).await;
    if registration.replaced {
        tracing::info!(device_id = %device.id, "previous signalling socket replaced");
    }
    record_audit(
        state,
        crate::service::audit_action::WS_CONNECT,
        Some(user_id),
        Some(device.id),
        None,
        None,
        None,
    )
    .await;
    registration
}

/// 发 Welcome + 在线快照 + 广播上线。返回 false 表示 socket 已经不能写。
async fn announce(
    state: &AppState,
    sink: &mut WsSink,
    device: &DeviceRecord,
    user_id: UserId,
) -> bool {
    let welcome = SignalServerToClient::Welcome {
        device_id: device.id,
        server_time_ms: now_ms(),
        heartbeat_ms: state.config.heartbeat_ms,
        protocol_version: PROTOCOL_VERSION,
    };
    if !send_signal(sink, &welcome).await {
        return false;
    }
    send_presence_snapshot(state, user_id, device.id, sink).await;
    let presence = SignalServerToClient::Presence {
        device_id: device.id,
        online: true,
        last_seen_ms: now_ms(),
    };
    state
        .broadcast_to_user(user_id, &presence, Some(device.id))
        .await;
    true
}

/// 主循环：出站信令与入站信令两条路，任一结束就退出。
async fn run_socket_loop(
    state: &AppState,
    device: &DeviceRecord,
    sink: &mut WsSink,
    stream: &mut SplitStream<WebSocket>,
    registration: &mut crate::hub::ClientRegistration,
) {
    loop {
        tokio::select! {
            outgoing = registration.receiver.recv() => {
                match outgoing {
                    Some(message) => {
                        if !send_signal(sink, &message).await {
                            break;
                        }
                    }
                    None => break,
                }
            }
            incoming = stream.next() => {
                match incoming {
                    Some(Ok(message)) => match decode_inbound(message) {
                        Inbound::Signal(signal) => {
                            if !handle_signal(state, device, sink, signal).await {
                                break;
                            }
                        }
                        Inbound::Invalid(reason) => {
                            send_error(sink, crate::error::BAD_REQUEST, &reason, false).await;
                        }
                        Inbound::Ignored => {}
                        Inbound::Closed => break,
                    },
                    Some(Err(err)) => {
                        tracing::debug!(device_id = %device.id, error = %err, "websocket read failed");
                        break;
                    }
                    None => break,
                }
            }
        }
    }
}

/// 收尾：注销、落 last_seen、清 presence、广播下线、关 socket。
async fn teardown(
    state: &AppState,
    device: &DeviceRecord,
    user_id: UserId,
    generation: u64,
    sink: &mut WsSink,
) {
    // 只注销「自己那一次注册」：旧 socket 的清理是异步的，
    // 无条件按 device_id 删会把刚重连上的新连接一起删掉。
    state.hub.unregister_generation(device.id, generation);
    let seen = now_ms();
    if let Err(err) = db::touch_device(state.db.pool(), device.id, seen).await {
        tracing::warn!(error = %err, "failed to persist last_seen on disconnect");
    }
    let offline = SignalServerToClient::Presence {
        device_id: device.id,
        online: false,
        last_seen_ms: seen,
    };
    state.mark_presence(device.id, user_id, false).await;
    state
        .broadcast_to_user(user_id, &offline, Some(device.id))
        .await;
    let _ = sink.close().await;
}

async fn send_presence_snapshot(
    state: &AppState,
    user_id: UserId,
    self_device: DeviceId,
    sink: &mut WsSink,
) {
    let devices = match db::list_devices_for_presence(state.db.pool(), user_id).await {
        Ok(devices) => devices,
        Err(err) => {
            let err = err.into_domain();
            send_error(sink, err.code, &err.message, false).await;
            return;
        }
    };
    for device in devices {
        if device.id == self_device {
            continue;
        }
        let message = SignalServerToClient::Presence {
            device_id: device.id,
            online: state.is_online(device.id).await,
            last_seen_ms: device.last_seen,
        };
        if !send_signal(sink, &message).await {
            return;
        }
    }
}

fn report_service_error(err: EasyRemoteError) {
    tracing::debug!(code = %err.code, message = %err.message, "signal request rejected");
}

async fn handle_signal(
    state: &AppState,
    device: &DeviceRecord,
    sink: &mut WsSink,
    signal: SignalClientToServer,
) -> bool {
    match signal {
        SignalClientToServer::Ping { nonce, sent_at_ms } => {
            let pong = SignalServerToClient::Pong {
                nonce,
                sent_at_ms,
                server_time_ms: now_ms(),
            };
            send_signal(sink, &pong).await
        }
        SignalClientToServer::Candidates {
            session_id,
            generation,
            candidates,
        } => {
            match service::submit_candidates(
                state,
                device,
                session_id,
                Some(generation),
                candidates,
                now_ms(),
            )
            .await
            {
                Ok(_) => true,
                Err(err) => {
                    report_service_error(err.clone());
                    send_error(sink, err.code, &err.message, false).await;
                    true
                }
            }
        }
        SignalClientToServer::Approve { session_id, pin } => {
            match service::approve_session(state, device, session_id, pin, now_ms(), None).await {
                Ok(_) => true,
                Err(err) => {
                    report_service_error(err.clone());
                    send_error(sink, err.code, &err.message, false).await;
                    true
                }
            }
        }
        SignalClientToServer::Reject { session_id, reason } => {
            match service::deny_session(state, device, session_id, &reason, now_ms(), None).await {
                Ok(_) => true,
                Err(err) => {
                    report_service_error(err.clone());
                    send_error(sink, err.code, &err.message, false).await;
                    true
                }
            }
        }
        SignalClientToServer::End { session_id, reason } => {
            match service::end_session(state, device, session_id, &reason, now_ms(), None).await {
                Ok(_) => true,
                Err(err) => {
                    report_service_error(err.clone());
                    send_error(sink, err.code, &err.message, false).await;
                    true
                }
            }
        }
        SignalClientToServer::Resync => {
            send_presence_snapshot(state, device.user_id, device.id, sink).await;
            true
        }
        SignalClientToServer::Hello { .. } => {
            send_error(
                sink,
                ErrorCode::AuthTokenInvalid,
                "hello was already completed",
                false,
            )
            .await;
            true
        }
        SignalClientToServer::Bye => false,
    }
}

/// Helper used by tests to build the upgrade payload body.
pub fn encode_signal(signal: &SignalClientToServer) -> Vec<u8> {
    match Frame::json(FrameKind::Signal, signal) {
        Ok(frame) => frame.to_vec(),
        Err(_) => Vec::new(),
    }
}

/// Decode a server signal from a binary WebSocket payload; public for client
/// crates and integration tests.
pub fn decode_server_signal(bytes: &[u8]) -> Result<SignalServerToClient, EasyRemoteError> {
    let frame = Frame::decode(Bytes::copy_from_slice(bytes))?;
    if frame.kind != FrameKind::Signal {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionVersionMismatch,
            "expected a Signal frame",
        ));
    }
    serde_json::from_slice(&frame.payload).map_err(EasyRemoteError::from)
}
