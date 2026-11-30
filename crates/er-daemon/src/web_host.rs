//! Host runtime for browser controllers (WebSocket media fallback).
//!
//! A browser cannot join the Noise/UDP peer session, so a web controller talks
//! to this runtime through the control plane's media bridge instead:
//!
//!   browser  <-- WebSocket -->  er-server media bridge  <-- WebSocket -->  er-hostd
//!
//! This module is transport-agnostic on purpose: it consumes [WebHostInbound]
//! and produces [WebHostOutbound], which the daemon drives over the bridge
//! socket. That keeps the interesting behaviour - capture, encode, keyframe
//! bookkeeping, input mapping, honest counters - testable without a network.
//!
//! Boundary notes:
//! * capture and encode are blocking (ffmpeg child process), so they run on a
//!   dedicated thread and hand frames over a bounded channel;
//! * input is injected through the same [InputSession] the UDP host uses; when
//!   no backend is available (macOS Accessibility permission missing) the
//!   report says so instead of counting a phantom injection;
//! * the encoder cannot be forced to emit an IDR (er-media has no such hook),
//!   so a keyframe request is counted and answered by the next scheduled GOP
//!   boundary; the report states it.

use crate::duplex::{open_capture_source, CaptureSourceKind};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::SessionId;
use er_input::{EventPoster, InputSession};
use er_media::capture::CaptureConfig;
use er_media::encode::EncoderConfig;
use er_proto::capability::{Capabilities, DisplayInfo, Platform, SessionPermissions};
use er_proto::media_ws::WsVideoCodec;
use er_proto::peer::{PeerMessage, VideoProfile};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// A silent browser tab is gone within this budget unless configured otherwise.
pub const DEFAULT_WEB_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// Host-side configuration for one web session.
#[derive(Debug, Clone)]
pub struct WebHostConfig {
    pub host_name: String,
    pub source: CaptureSourceKind,
    pub capture: CaptureConfig,
    pub encoder: EncoderConfig,
    /// Stop after this many encoded access units (None = until the browser leaves).
    pub max_frames: Option<u64>,
    pub permissions: SessionPermissions,
    pub app_version: String,
    pub idle_timeout: Option<Duration>,
    /// Why no input backend is attached (None when one is).
    pub input_unavailable_reason: Option<String>,
    /// Optional PIN the controller must submit before input is injected.
    ///
    /// Enforced here rather than on the server: the PIN proves the person at the
    /// controller was told the code by the person at the host, which the control
    /// plane cannot verify.
    pub session_pin: String,
}

impl WebHostConfig {
    pub fn new(
        host_name: impl Into<String>,
        capture: CaptureConfig,
        encoder: EncoderConfig,
    ) -> Self {
        Self {
            host_name: host_name.into(),
            source: CaptureSourceKind::Platform,
            capture,
            encoder,
            max_frames: None,
            permissions: SessionPermissions::control(),
            app_version: er_core::version::APP_VERSION.to_string(),
            idle_timeout: Some(DEFAULT_WEB_IDLE_TIMEOUT),
            input_unavailable_reason: None,
            session_pin: String::new(),
        }
    }

    fn video_profile(&self) -> VideoProfile {
        VideoProfile {
            codec: self.encoder.codec.ffmpeg_name().to_string(),
            width: self.encoder.width,
            height: self.encoder.height,
            fps: self.encoder.fps,
            bitrate_kbps: self.encoder.bitrate_kbps,
            keyframe_interval: self.encoder.gop,
        }
    }

    /// Codec the fallback header must announce for this encoder.
    pub fn ws_codec(&self) -> WsVideoCodec {
        ws_codec_for(self.encoder.codec.ffmpeg_name())
    }
}

/// Map an ffmpeg encoder name onto the WebSocket media codec tag.
pub fn ws_codec_for(encoder_name: &str) -> WsVideoCodec {
    let name = encoder_name.to_ascii_lowercase();
    if name.contains("265") || name.contains("hevc") {
        WsVideoCodec::HevcAnnexB
    } else {
        WsVideoCodec::AvcAnnexB
    }
}

/// What the bridge delivers to the runtime.
///
/// TODO(N5)：Message 变体较大（PeerMessage 约 300 字节），Box 化需要同步改桥接层；
/// 留到 P12 与 WS 媒体桥一起收敛。
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum WebHostInbound {
    /// The bridge paired this socket with the browser.
    Joined { peer_present: bool },
    /// A control message from the browser.
    Message(PeerMessage),
    /// The bridge or the browser closed the session.
    Closed(String),
}

/// What the runtime hands to the bridge.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum WebHostOutbound {
    Video {
        data: Vec<u8>,
        keyframe: bool,
        timestamp_us: u64,
        codec: WsVideoCodec,
    },
    Control(PeerMessage),
    /// The runtime is finished; the transport should close the socket.
    Finish {
        reason: String,
    },
}

/// What the host observed during one web session.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WebHostReport {
    pub session_id: String,
    pub hello_acked: bool,
    /// Platform the browser announced in its Hello.
    pub peer_platform: Option<Platform>,
    /// True when the peer is a browser, i.e. when the WS fallback is required.
    pub ws_media_enabled: bool,
    pub video_frames_sent: u64,
    pub video_bytes_sent: u64,
    pub keyframes: u64,
    pub keyframe_requests: u64,
    pub input_events: u64,
    pub input_injected: u64,
    pub input_failures: u64,
    /// True when the host asked for a PIN before accepting input.
    pub pin_required: bool,
    /// True once a correct PIN arrived.
    pub pin_verified: bool,
    /// Input events refused because no valid PIN had been submitted yet.
    pub input_rejected_pin: u64,
    /// Set when events arrived but no backend could inject them.
    pub input_skipped_reason: Option<String>,
    pub capture_source: CaptureSourceKind,
    pub capture_fallback: Option<String>,
    pub media_error: Option<String>,
    pub closed: Option<String>,
    pub elapsed_ms: u64,
}

struct MediaRun {
    stats: crate::HostMediaStats,
    source: CaptureSourceKind,
    fallback: Option<String>,
}

/// Drive one browser session until the peer leaves, capture ends or the idle
/// bound fires. Returns measured counters, never estimates.
pub async fn run_web_host<P: EventPoster>(
    session_id: SessionId,
    config: WebHostConfig,
    mut inbound: mpsc::Receiver<WebHostInbound>,
    outbound: mpsc::Sender<WebHostOutbound>,
    mut input: Option<InputSession<P>>,
) -> WebHostReport {
    let started = Instant::now();
    let mut report = WebHostReport {
        session_id: session_id.to_string(),
        ..WebHostReport::default()
    };
    // PIN gate: set once from configuration, then tracked per session.
    let pin_required = !config.session_pin.is_empty();
    let mut pin_verified = false;
    let mut pin_attempts: u8 = 3;

    // --- media thread -------------------------------------------------------
    let stop = Arc::new(AtomicBool::new(false));
    let media_stop = Arc::clone(&stop);
    let keyframe_requests = Arc::new(AtomicBool::new(false));
    let media_keyframe_requests = Arc::clone(&keyframe_requests);
    let source_kind = config.source;
    let capture_cfg = config.capture.clone();
    let encoder_cfg = config.encoder.clone();
    let max_frames = config.max_frames;
    let codec = config.ws_codec();
    let (video_tx, mut video_rx) = mpsc::channel::<(Vec<u8>, bool)>(32);
    let media_task = tokio::task::spawn_blocking(move || -> Result<MediaRun> {
        let (mut source, used_source, fallback) = open_capture_source(source_kind, capture_cfg)?;
        let mut encoder = er_media::encode::FfmpegEncoder::new(encoder_cfg)?;
        let stats = crate::run_host_media_to(
            &video_tx,
            source.as_mut(),
            &mut encoder,
            max_frames,
            &media_stop,
            Some(&media_keyframe_requests),
        )?;
        Ok(MediaRun {
            stats,
            source: used_source,
            fallback,
        })
    });

    // --- event loop ---------------------------------------------------------
    let idle_budget = config.idle_timeout.unwrap_or_default();
    let mut last_peer_activity = Instant::now();
    let mut video_open = true;
    let mut first_input_error: Option<String> = None;
    loop {
        let idle_deadline = last_peer_activity + idle_budget;
        tokio::select! {
            _ = tokio::time::sleep_until(tokio::time::Instant::from_std(idle_deadline)),
                if config.idle_timeout.is_some() => {
                report.closed = Some(format!(
                    "idle-timeout: the browser sent nothing for {}ms",
                    idle_budget.as_millis()
                ));
                break;
            }
            video = video_rx.recv(), if video_open => {
                match video {
                    Some((data, keyframe)) => {
                        let item = WebHostOutbound::Video {
                            data,
                            keyframe,
                            timestamp_us: started.elapsed().as_micros().min(u64::MAX as u128) as u64,
                            codec,
                        };
                        if outbound.send(item).await.is_err() {
                            report.closed = Some("media bridge closed".to_string());
                            break;
                        }
                    }
                    None => video_open = false,
                }
            }
            incoming = inbound.recv() => {
                let incoming = match incoming {
                    Some(incoming) => incoming,
                    None => {
                        report.closed = Some("bridge-channel-closed".to_string());
                        break;
                    }
                };
                last_peer_activity = Instant::now();
                match incoming {
                    WebHostInbound::Joined { .. } => {}
                    WebHostInbound::Closed(reason) => {
                        report.closed = Some(reason);
                        break;
                    }
                    WebHostInbound::Message(message) => match message {
                        PeerMessage::Hello { platform, requested, .. } => {
                            report.peer_platform = Some(platform);
                            // A browser cannot carry the UDP session: the
                            // fallback is required, not optional.
                            report.ws_media_enabled = platform == Platform::Web;
                            let displays = vec![DisplayInfo {
                                index: 0,
                                name: "Display 0".to_string(),
                                width: config.capture.width,
                                height: config.capture.height,
                                refresh_mhz: config.capture.fps.saturating_mul(1000),
                                primary: true,
                                scale_factor_milli: 1000,
                            }];
                            let ack = PeerMessage::HelloAck {
                                protocol_version: er_core::version::PROTOCOL_VERSION,
                                host_name: config.host_name.clone(),
                                platform: Platform::current(),
                                app_version: config.app_version.clone(),
                                capabilities: Capabilities::baseline(Platform::current()),
                                granted: grant_permissions(config.permissions, requested),
                                displays,
                                video: config.video_profile(),
                                requires_pin: pin_required,
                            };
                            if outbound.send(WebHostOutbound::Control(ack)).await.is_err() {
                                report.closed = Some("media bridge closed".to_string());
                                break;
                            }
                            report.hello_acked = true;
                            if pin_required {
                                report.pin_required = true;
                                let challenge = PeerMessage::PinRequired {
                                    attempts_left: pin_attempts,
                                };
                                if outbound.send(WebHostOutbound::Control(challenge)).await.is_err() {
                                    report.closed = Some("media bridge closed".to_string());
                                    break;
                                }
                            }
                        }
                        PeerMessage::PinSubmit { pin } => {
                            if !pin_required {
                                // Nothing to verify; answering keeps the peer from
                                // waiting for a result that will never come.
                                let result = PeerMessage::PinResult { ok: true, attempts_left: 0 };
                                let _ = outbound.send(WebHostOutbound::Control(result)).await;
                                continue;
                            }
                            if pin_verified {
                                let result = PeerMessage::PinResult { ok: true, attempts_left: pin_attempts };
                                let _ = outbound.send(WebHostOutbound::Control(result)).await;
                                continue;
                            }
                            let ok = constant_time_eq(pin.as_bytes(), config.session_pin.as_bytes());
                            if ok {
                                pin_verified = true;
                                report.pin_verified = true;
                                let result = PeerMessage::PinResult { ok: true, attempts_left: pin_attempts };
                                if outbound.send(WebHostOutbound::Control(result)).await.is_err() {
                                    report.closed = Some("media bridge closed".to_string());
                                    break;
                                }
                                tracing::info!("controller supplied the correct session PIN");
                            } else {
                                pin_attempts = pin_attempts.saturating_sub(1);
                                let result = PeerMessage::PinResult { ok: false, attempts_left: pin_attempts };
                                let _ = outbound.send(WebHostOutbound::Control(result)).await;
                                tracing::warn!(attempts_left = pin_attempts, "wrong session PIN");
                                if pin_attempts == 0 {
                                    let end = PeerMessage::End {
                                        reason: "too many wrong PIN attempts".to_string(),
                                    };
                                    let _ = outbound.send(WebHostOutbound::Control(end)).await;
                                    report.closed = Some("too many wrong PIN attempts".to_string());
                                    break;
                                }
                            }
                        }
                        PeerMessage::Input { event } => {
                            report.input_events += 1;
                            if pin_required && !pin_verified {
                                // Watching is allowed before the PIN; controlling is not.
                                report.input_rejected_pin += 1;
                                continue;
                            }
                            match input.as_mut() {
                                Some(input) => match input.inject(&event) {
                                    Ok(()) => report.input_injected += 1,
                                    Err(err) => {
                                        report.input_failures += 1;
                                        if first_input_error.is_none() {
                                            first_input_error =
                                                Some(format!("{}: {}", err.code.token(), err.message));
                                        }
                                    }
                                },
                                None => {
                                    report.input_failures += 1;
                                    report.input_skipped_reason = Some(
                                        config
                                            .input_unavailable_reason
                                            .clone()
                                            .unwrap_or_else(|| "no input backend is configured".to_string()),
                                    );
                                }
                            }
                        }
                        PeerMessage::RequestKeyframe { .. } => {
                            report.keyframe_requests += 1;
                            // The browser reloaded its decoder: restart the
                            // encoder so a self-contained IDR follows instead of
                            // the next natural GOP boundary.
                            keyframe_requests.store(true, Ordering::SeqCst);
                        }
                        PeerMessage::Ping { seq, sent_us } => {
                            let pong = PeerMessage::Pong {
                                seq,
                                sent_us,
                                echo_us: started.elapsed().as_micros().min(u64::MAX as u128) as u64,
                            };
                            if outbound.send(WebHostOutbound::Control(pong)).await.is_err() {
                                report.closed = Some("media bridge closed".to_string());
                                break;
                            }
                        }
                        PeerMessage::End { reason } => {
                            report.closed = Some(reason);
                            break;
                        }
                        PeerMessage::Error { code, message, fatal } => {
                            if fatal {
                                report.closed = Some(format!("browser error: {} {message}", code.token()));
                                break;
                            }
                        }
                        other => {
                            tracing::debug!(message = other.name(), "web host ignored a peer message");
                        }
                    },
                }
            }
        }
    }

    // --- teardown -----------------------------------------------------------
    stop.store(true, Ordering::Relaxed);
    if let Some(input) = input.as_mut() {
        if let Err(err) = input.close() {
            tracing::debug!(code = %err.code.token(), "input session close failed");
        }
    }
    match tokio::time::timeout(Duration::from_secs(10), media_task).await {
        Ok(Ok(Ok(run))) => {
            report.video_frames_sent = run.stats.frames_sent;
            report.video_bytes_sent = run.stats.bytes_sent;
            report.keyframes = run.stats.keyframes;
            report.capture_source = run.source;
            report.capture_fallback = run.fallback;
        }
        Ok(Ok(Err(err))) => {
            report.media_error = Some(format!("{}: {}", err.code.token(), err.message));
        }
        Ok(Err(join)) => report.media_error = Some(format!("media task panicked: {join}")),
        Err(_) => report.media_error = Some("media thread did not stop within 10s".to_string()),
    }
    if let Some(message) = first_input_error {
        tracing::debug!(message, "web host input injection reported failures");
    }
    if report.input_skipped_reason.is_some() && report.input_events == 0 {
        // No event arrived, so nothing was skipped: the field describes an
        // observed skip, not a configuration guess.
        report.input_skipped_reason = None;
    }
    report.elapsed_ms = started.elapsed().as_millis() as u64;
    let _ = outbound
        .send(WebHostOutbound::Finish {
            reason: report
                .closed
                .clone()
                .unwrap_or_else(|| "finished".to_string()),
        })
        .await;
    report
}

/// Compare two secrets without leaking the matching prefix length.
///
/// 唯一实现在 [`er_core::util::constant_time_eq`]（R6）。
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    er_core::util::constant_time_eq(a, b)
}

pub fn grant_permissions(
    host: SessionPermissions,
    requested: SessionPermissions,
) -> SessionPermissions {
    SessionPermissions {
        video: host.video && requested.video,
        audio: host.audio && requested.audio,
        input: host.input && requested.input,
        clipboard: host.clipboard && requested.clipboard,
        files: host.files && requested.files,
        files_write: host.files_write && requested.files_write,
    }
}

/// A session without video has nothing to send over the fallback.
pub fn require_video(permissions: SessionPermissions) -> Result<()> {
    if permissions.video {
        Ok(())
    } else {
        Err(EasyRemoteError::new(
            ErrorCode::SessionPermissionDenied,
            "the host did not grant screen sharing for this session",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use er_input::{DisplayLayout, PlatformEvent, RateLimitPolicy};
    use er_media::PixelFormat;
    use std::sync::Mutex;

    #[derive(Debug, Clone, PartialEq)]
    enum Posted {
        Key { code: u16, pressed: bool },
        Pointer { x: f64, y: f64 },
        Other,
    }

    struct RecordingPoster {
        events: Arc<Mutex<Vec<Posted>>>,
        name: &'static str,
    }

    impl RecordingPoster {
        fn new() -> (Self, Arc<Mutex<Vec<Posted>>>) {
            let events = Arc::new(Mutex::new(Vec::new()));
            (
                Self {
                    events: Arc::clone(&events),
                    name: "recording",
                },
                events,
            )
        }
    }

    impl EventPoster for RecordingPoster {
        fn post(&mut self, event: PlatformEvent) -> Result<()> {
            let recorded = match event {
                PlatformEvent::Key { code, pressed, .. } => Posted::Key { code, pressed },
                // Absolute pointer events arrive in global desktop points after
                // the display layout resolved the normalised position.
                PlatformEvent::MouseMove { x, y } => Posted::Pointer { x, y },
                _ => Posted::Other,
            };
            self.events
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push(recorded);
            Ok(())
        }

        fn release_modifiers(&mut self) -> Result<()> {
            Ok(())
        }

        fn backend_name(&self) -> &'static str {
            self.name
        }
    }

    fn capture_config() -> CaptureConfig {
        CaptureConfig {
            display_index: 0,
            fps: 10,
            width: 160,
            height: 90,
            format: PixelFormat::Bgra,
            capture_cursor: false,
            device_index: None,
        }
    }

    fn encoder_config() -> EncoderConfig {
        let mut config = EncoderConfig::new(160, 90, 10, 200);
        config.gop = 5;
        config
    }

    fn web_config() -> WebHostConfig {
        let mut config = WebHostConfig::new("web-host", capture_config(), encoder_config());
        config.source = CaptureSourceKind::Synthetic;
        config.idle_timeout = Some(Duration::from_secs(5));
        config
    }

    fn input_session(poster: RecordingPoster) -> InputSession<RecordingPoster> {
        InputSession::new(
            poster,
            DisplayLayout::single(160.0, 90.0, 1.0),
            RateLimitPolicy::default(),
        )
    }

    async fn drain_until_finish(mut rx: mpsc::Receiver<WebHostOutbound>) -> Vec<WebHostOutbound> {
        let mut out = Vec::new();
        while let Ok(Some(item)) = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
            let finish = matches!(item, WebHostOutbound::Finish { .. });
            out.push(item);
            if finish {
                break;
            }
        }
        out
    }

    #[tokio::test]
    async fn a_web_hello_enables_the_fallback_and_acks_the_profile() {
        let (in_tx, in_rx) = mpsc::channel(8);
        let (out_tx, out_rx) = mpsc::channel(8);
        let config = web_config();
        let handle = tokio::spawn(run_web_host::<RecordingPoster>(
            SessionId::generate(),
            config,
            in_rx,
            out_tx,
            None,
        ));
        in_tx
            .send(WebHostInbound::Message(PeerMessage::Hello {
                protocol_version: er_core::version::PROTOCOL_VERSION,
                device_name: "chrome".into(),
                platform: Platform::Web,
                app_version: "web".into(),
                capabilities: Capabilities::baseline(Platform::Web),
                requested: SessionPermissions::control(),
            }))
            .await
            .expect("hello");
        in_tx
            .send(WebHostInbound::Closed("browser closed".into()))
            .await
            .expect("close");

        let out = drain_until_finish(out_rx).await;
        let ack = out
            .iter()
            .find_map(|item| match item {
                WebHostOutbound::Control(PeerMessage::HelloAck { video, granted, .. }) => {
                    Some((video.clone(), *granted))
                }
                _ => None,
            })
            .expect("hello ack");
        assert!(
            ack.0.codec.starts_with("h264"),
            "the negotiated codec must describe the real encoder: {}",
            ack.0.codec
        );
        assert_eq!((ack.0.width, ack.0.height), (160, 90));
        assert!(ack.1.video && ack.1.input);

        let report = handle.await.expect("runtime finishes");
        assert!(report.hello_acked);
        assert_eq!(report.peer_platform, Some(Platform::Web));
        assert!(
            report.ws_media_enabled,
            "a web peer must enable the WS fallback"
        );
        assert_eq!(report.closed.as_deref(), Some("browser closed"));
    }

    #[tokio::test]
    async fn native_peer_does_not_enable_the_fallback() {
        let (in_tx, in_rx) = mpsc::channel(8);
        let (out_tx, out_rx) = mpsc::channel(8);
        let handle = tokio::spawn(run_web_host::<RecordingPoster>(
            SessionId::generate(),
            web_config(),
            in_rx,
            out_tx,
            None,
        ));
        in_tx
            .send(WebHostInbound::Message(PeerMessage::Hello {
                protocol_version: er_core::version::PROTOCOL_VERSION,
                device_name: "mac".into(),
                platform: Platform::Macos,
                app_version: "0.1".into(),
                capabilities: Capabilities::baseline(Platform::Macos),
                requested: SessionPermissions::control(),
            }))
            .await
            .expect("hello");
        in_tx
            .send(WebHostInbound::Closed("done".into()))
            .await
            .expect("close");
        let _ = drain_until_finish(out_rx).await;
        let report = handle.await.expect("runtime finishes");
        assert_eq!(report.peer_platform, Some(Platform::Macos));
        assert!(!report.ws_media_enabled);
    }

    #[tokio::test]
    async fn input_events_are_mapped_and_counted() {
        let (poster, posted) = RecordingPoster::new();
        let (in_tx, in_rx) = mpsc::channel(8);
        let (out_tx, out_rx) = mpsc::channel(8);
        let handle = tokio::spawn(run_web_host(
            SessionId::generate(),
            web_config(),
            in_rx,
            out_tx,
            Some(input_session(poster)),
        ));
        in_tx
            .send(WebHostInbound::Message(PeerMessage::Input {
                event: er_proto::input::InputEvent::PointerMove {
                    x: 0.5,
                    y: 0.25,
                    absolute: true,
                    display: 0,
                },
            }))
            .await
            .expect("pointer");
        in_tx
            .send(WebHostInbound::Message(PeerMessage::Input {
                event: er_proto::input::InputEvent::Key {
                    code: er_proto::input::KeyCode::new(0x04),
                    pressed: true,
                    modifiers: 0,
                },
            }))
            .await
            .expect("key");
        in_tx
            .send(WebHostInbound::Closed("bye".into()))
            .await
            .expect("close");
        let _ = drain_until_finish(out_rx).await;
        let report = handle.await.expect("runtime finishes");
        assert_eq!(report.input_events, 2);
        assert_eq!(report.input_injected, 2, "both events reached the poster");
        assert_eq!(report.input_failures, 0);
        assert!(report.input_skipped_reason.is_none());
        let events = posted
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone();
        assert!(
            // 0.5 of a 160-point display is 80 points; 0.25 of 90 is 22.5.
            events.iter().any(|event| matches!(event, Posted::Pointer { x, y } if (*x - 80.0).abs() < 1e-6 && (*y - 22.5).abs() < 1e-6)),
            "the pointer position must reach the poster: {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Posted::Key { pressed: true, .. })),
            "the key press must reach the poster: {events:?}"
        );
    }

    #[tokio::test]
    async fn input_without_a_backend_reports_the_skip_and_the_reason() {
        let (in_tx, in_rx) = mpsc::channel(8);
        let (out_tx, out_rx) = mpsc::channel(8);
        let mut config = web_config();
        config.input_unavailable_reason =
            Some("macOS Accessibility permission is not granted".to_string());
        let handle = tokio::spawn(run_web_host::<RecordingPoster>(
            SessionId::generate(),
            config,
            in_rx,
            out_tx,
            None,
        ));
        in_tx
            .send(WebHostInbound::Message(PeerMessage::Input {
                event: er_proto::input::InputEvent::PointerMove {
                    x: 0.1,
                    y: 0.1,
                    absolute: true,
                    display: 0,
                },
            }))
            .await
            .expect("input");
        in_tx
            .send(WebHostInbound::Closed("bye".into()))
            .await
            .expect("close");
        let _ = drain_until_finish(out_rx).await;
        let report = handle.await.expect("runtime finishes");
        assert_eq!(report.input_events, 1);
        assert_eq!(report.input_injected, 0);
        assert_eq!(report.input_failures, 1);
        assert_eq!(
            report.input_skipped_reason.as_deref(),
            Some("macOS Accessibility permission is not granted"),
            "a skipped injection must carry the real reason"
        );
    }

    /// The synthetic source must really produce encoded access units that carry
    /// the fallback header; a placeholder would fail here.
    #[tokio::test]
    async fn input_is_refused_until_the_session_pin_is_accepted() {
        let (poster, _posted) = RecordingPoster::new();
        let (in_tx, in_rx) = mpsc::channel(8);
        let (out_tx, out_rx) = mpsc::channel(8);
        let mut config = web_config();
        config.session_pin = "4821".to_string();
        let handle = tokio::spawn(run_web_host(
            SessionId::generate(),
            config,
            in_rx,
            out_tx,
            Some(input_session(poster)),
        ));

        in_tx
            .send(WebHostInbound::Message(PeerMessage::Hello {
                protocol_version: 1,
                device_name: "browser".into(),
                platform: er_proto::capability::Platform::Web,
                app_version: "0.1.0".into(),
                capabilities: er_proto::capability::Capabilities::baseline(
                    er_proto::capability::Platform::Web,
                ),
                requested: er_proto::capability::SessionPermissions::control(),
            }))
            .await
            .expect("hello");

        // Input before the PIN must not reach the poster.
        in_tx
            .send(WebHostInbound::Message(PeerMessage::Input {
                event: er_proto::input::InputEvent::Key {
                    code: er_proto::input::KeyCode::new(0x04),
                    pressed: true,
                    modifiers: 0,
                },
            }))
            .await
            .expect("blocked input");

        in_tx
            .send(WebHostInbound::Message(PeerMessage::PinSubmit {
                pin: "0000".into(),
            }))
            .await
            .expect("wrong pin");

        in_tx
            .send(WebHostInbound::Message(PeerMessage::PinSubmit {
                pin: "4821".into(),
            }))
            .await
            .expect("right pin");
        in_tx
            .send(WebHostInbound::Message(PeerMessage::Input {
                event: er_proto::input::InputEvent::Key {
                    code: er_proto::input::KeyCode::new(0x05),
                    pressed: true,
                    modifiers: 0,
                },
            }))
            .await
            .expect("allowed input");

        in_tx
            .send(WebHostInbound::Closed("bye".into()))
            .await
            .expect("close");
        let _ = drain_until_finish(out_rx).await;
        let report = handle.await.expect("runtime finishes");

        assert!(report.pin_required, "the host must ask for the PIN");
        assert!(report.pin_verified, "the correct PIN must be accepted");
        assert_eq!(report.input_events, 2);
        assert_eq!(
            report.input_rejected_pin, 1,
            "input before the PIN is refused"
        );
        assert_eq!(
            report.input_injected, 1,
            "only the unlocked event is injected"
        );
    }

    #[tokio::test]
    async fn a_wrong_pin_three_times_ends_the_session() {
        let (poster, _posted) = RecordingPoster::new();
        let (in_tx, in_rx) = mpsc::channel(8);
        let (out_tx, out_rx) = mpsc::channel(8);
        let mut config = web_config();
        config.session_pin = "1357".to_string();
        let handle = tokio::spawn(run_web_host(
            SessionId::generate(),
            config,
            in_rx,
            out_tx,
            Some(input_session(poster)),
        ));
        for _ in 0..3 {
            in_tx
                .send(WebHostInbound::Message(PeerMessage::PinSubmit {
                    pin: "9999".into(),
                }))
                .await
                .expect("wrong pin");
        }
        let _ = drain_until_finish(out_rx).await;
        let report = handle.await.expect("runtime finishes");
        assert!(!report.pin_verified);
        assert_eq!(report.input_injected, 0);
        assert!(
            report.closed.as_deref().unwrap_or("").contains("PIN"),
            "the session must end with a PIN reason: {:?}",
            report.closed
        );
    }

    #[tokio::test]
    async fn synthetic_capture_produces_headed_annexb_frames() {
        let (in_tx, in_rx) = mpsc::channel(8);
        let (out_tx, mut out_rx) = mpsc::channel(64);
        let mut config = web_config();
        config.max_frames = Some(3);
        let handle = tokio::spawn(run_web_host::<RecordingPoster>(
            SessionId::generate(),
            config,
            in_rx,
            out_tx,
            None,
        ));
        let mut frames = 0usize;
        let mut saw_keyframe = false;
        let mut saw_annexb_start_code = false;
        while let Ok(Some(item)) =
            tokio::time::timeout(Duration::from_secs(20), out_rx.recv()).await
        {
            match item {
                WebHostOutbound::Video {
                    data,
                    keyframe,
                    codec,
                    ..
                } => {
                    frames += 1;
                    if frames == 3 {
                        // A browser would keep the session open; closing it here
                        // ends the runtime deterministically after real frames.
                        let _ = in_tx
                            .send(WebHostInbound::Closed("test received three frames".into()))
                            .await;
                    }
                    saw_keyframe |= keyframe;
                    assert_eq!(codec, WsVideoCodec::AvcAnnexB);
                    // Annex B access units start with a start code; a synthetic
                    // filler would not.
                    if data.starts_with(&[0, 0, 0, 1]) || data.starts_with(&[0, 0, 1]) {
                        saw_annexb_start_code = true;
                    }
                }
                WebHostOutbound::Finish { .. } => break,
                _ => {}
            }
        }
        let report = handle.await.expect("runtime finishes");
        assert!(frames > 0, "the capture produced no frames");
        assert!(report.video_frames_sent > 0, "report: {report:?}");
        assert_eq!(report.capture_source, CaptureSourceKind::Synthetic);
        assert!(
            report.capture_fallback.is_none(),
            "a configured synthetic source is not a fallback"
        );
        assert!(saw_keyframe, "the first frames of a GOP must be keyframes");
        assert!(
            saw_annexb_start_code,
            "encoded access units must be Annex B"
        );
    }
}
