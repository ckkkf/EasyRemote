//! 被控端运行时：采集 → 编码 → 视频通道，输入注入、剪贴板接收与文件接收。
//!
//! 边界：这里只做「把会话变成可操作的桌面」，不含控制面编排（在 er-agent 的 control 客户端）
//! 也不含平台 API（在 er-media / er-input / er-clipboard）。合成帧源只用于测试与显式配置。

use er_agent::session::{SessionEvent, SessionHandle};
use er_clipboard::{ApplyOutcome, ClipboardBackend, ClipboardSync};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::SessionId;
use er_files::{run_receiver, FileReceiver, ReceiverConfig, TransferEvent};
use er_input::{EventPoster, InputSession};
use er_media::capture::{CaptureConfig, FrameSource};
use er_media::encode::{EncoderConfig, FfmpegEncoder};
use er_proto::capability::{Capabilities, DisplayInfo, Platform, SessionPermissions};
use er_proto::framing::{Frame, FrameKind};
use er_proto::peer::{PeerMessage, VideoProfile};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

use super::{now_us, send_peer};

/// Default silent-peer bound for [HostRuntimeConfig::idle_timeout].
///
/// The controller runtime pings once per second, so a healthy session crosses
/// this only when the peer process is gone.
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(45);

/// Where the host takes its frames from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CaptureSourceKind {
    /// Real platform capture (ffmpeg avfoundation on macOS).
    #[default]
    Platform,
    /// Deterministic generated frames for tests and headless CI.
    Synthetic,
}

/// Host-side runtime configuration.
#[derive(Debug, Clone)]
pub struct HostRuntimeConfig {
    pub host_name: String,
    pub source: CaptureSourceKind,
    pub capture: CaptureConfig,
    pub encoder: EncoderConfig,
    /// Directory files land in. Created when missing.
    pub receive_dir: PathBuf,
    /// Stop capturing after this many frames (None = until the session ends).
    pub max_frames: Option<u64>,
    /// Permissions the host grants for this session.
    pub permissions: SessionPermissions,
    /// Clipboard poll cadence.
    pub clipboard_poll: Duration,
    /// Close the session when the peer has been completely silent this long.
    ///
    /// A normal close travels as a peer `End`, but a killed peer process never
    /// sends one: without this bound the runtime would sit in its event loop
    /// until the caller's shutdown signal, which in `er-hostd` only fires on
    /// ctrl-c. `None` disables the bound for callers that supervise sessions
    /// themselves.
    pub idle_timeout: Option<Duration>,
    pub app_version: String,
}

impl HostRuntimeConfig {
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
            receive_dir: std::env::temp_dir().join("easyremote-received"),
            max_frames: None,
            permissions: SessionPermissions::control(),
            clipboard_poll: Duration::from_millis(500),
            idle_timeout: Some(DEFAULT_IDLE_TIMEOUT),
            app_version: er_core::version::APP_VERSION.to_string(),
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
}

/// One file the host durably received.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReceivedFile {
    pub path: PathBuf,
    pub bytes: u64,
    pub sha256: String,
    pub resumed_from: u64,
}

/// What the host observed during one session.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HostReport {
    pub session_id: String,
    pub hello_acked: bool,
    pub input_events: u64,
    pub input_injected: u64,
    pub input_failures: u64,
    pub clipboard_updates: u64,
    pub clipboard_applied: u64,
    /// Polls the engine deliberately did not send (de-duplication + echoes).
    pub clipboard_suppressed: u64,
    /// Polls absorbed by an expected local change (the predicted echo).
    pub clipboard_expected_matched: u64,
    pub clipboard_last_text: Option<String>,
    pub files_received: Vec<ReceivedFile>,
    pub file_failures: u64,
    pub video_frames_sent: u64,
    pub video_bytes_sent: u64,
    pub video_keyframes: u64,
    /// Capture source that actually produced frames. Differs from the configured
    /// one when platform capture failed and the runtime degraded to synthetic.
    pub capture_source: CaptureSourceKind,
    /// Why the configured platform capture was replaced (None = it worked).
    pub capture_fallback: Option<String>,
    pub media_error: Option<String>,
    /// `RequestKeyframe` messages the controller sent.
    pub keyframe_requests: u64,
    /// Keyframe requests the media loop satisfied by restarting the encoder.
    pub video_forced_keyframes: u64,
    pub closed: Option<String>,
    pub path_errors: u64,
}

/// Host runtime: capture/encode, injection, clipboard and file intake.
pub struct HostRuntime<B: ClipboardBackend, P: EventPoster> {
    pub session_id: SessionId,
    pub config: HostRuntimeConfig,
    pub clipboard: Option<Arc<ClipboardSync<B>>>,
    pub input: Option<InputSession<P>>,
}

impl<B: ClipboardBackend, P: EventPoster> HostRuntime<B, P> {
    pub fn new(
        session_id: SessionId,
        config: HostRuntimeConfig,
        clipboard: Option<Arc<ClipboardSync<B>>>,
        input: Option<InputSession<P>>,
    ) -> Self {
        Self {
            session_id,
            config,
            clipboard,
            input,
        }
    }

    /// Run until the peer ends the session or \`shutdown\` fires.
    pub async fn run(
        mut self,
        session: SessionHandle,
        mut shutdown: oneshot::Receiver<()>,
    ) -> Result<HostReport> {
        let SessionHandle {
            mut events,
            control_out,
            video_out,
            feedback_out,
            remote,
            ..
        } = session;
        // Dropping any sender closes the matching channel and makes the session
        // runner return; keep the unused ones alive for the whole runtime.
        let _feedback_out = feedback_out;

        let mut report = HostReport {
            session_id: self.session_id.to_string(),
            ..HostReport::default()
        };

        // --- media thread ---------------------------------------------------
        let stop = Arc::new(AtomicBool::new(false));
        let media_stop = Arc::clone(&stop);
        // Set by the event loop below when the controller asks for an IDR; the
        // media thread swaps it and forces the encoder to restart.
        let keyframe_requests = Arc::new(AtomicBool::new(false));
        let media_keyframe_requests = Arc::clone(&keyframe_requests);
        let source_kind = self.config.source;
        let capture_cfg = self.config.capture.clone();
        let encoder_cfg = self.config.encoder.clone();
        let max_frames = self.config.max_frames;
        let media_task = tokio::task::spawn_blocking(move || -> Result<HostMediaRun> {
            // A missing platform permission must not kill the whole session: the
            // host degrades to the synthetic source and records why, so the
            // report never claims a real capture it did not perform.
            let (mut source, used_source, fallback) =
                open_capture_source(source_kind, capture_cfg)?;
            let mut encoder = FfmpegEncoder::new(encoder_cfg)?;
            let stats = crate::run_host_media_to(
                &video_out,
                source.as_mut(),
                &mut encoder,
                max_frames,
                &media_stop,
                Some(&media_keyframe_requests),
            )?;
            Ok(HostMediaRun {
                stats,
                source: used_source,
                fallback,
            })
        });

        // --- file receiver --------------------------------------------------
        std::fs::create_dir_all(&self.config.receive_dir).map_err(|err| {
            EasyRemoteError::new(
                ErrorCode::InternalStorage,
                format!("cannot create receive dir: {err}"),
            )
        })?;
        let receiver = FileReceiver::new(ReceiverConfig::new(&self.config.receive_dir)).await?;
        let (file_tx, file_rx) = mpsc::channel::<Frame>(256);
        let (file_event_tx, mut file_event_rx) = mpsc::channel::<TransferEvent>(64);
        let receiver_control = control_out.clone();
        let receiver_task = tokio::spawn(async move {
            run_receiver(receiver, file_rx, receiver_control, file_event_tx).await
        });

        // --- clipboard publisher -------------------------------------------
        let mut clipboard_task = None;
        if let Some(sync) = self.clipboard.clone() {
            let poll = self.config.clipboard_poll.max(Duration::from_millis(20));
            let control = control_out.clone();
            clipboard_task = Some(tokio::spawn(async move {
                let mut ticker = tokio::time::interval(poll);
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                ticker.tick().await;
                loop {
                    ticker.tick().await;
                    match sync.poll_once().await {
                        Ok(Some(update)) => {
                            let message = PeerMessage::Clipboard { update };
                            if let Ok(payload) = message.encode() {
                                if control
                                    .send(Frame::new(FrameKind::Control, payload))
                                    .await
                                    .is_err()
                                {
                                    return;
                                }
                            }
                        }
                        Ok(None) => {}
                        Err(err) => {
                            tracing::debug!(code = %err.code.token(), "host clipboard poll failed");
                        }
                    }
                }
            }));
        }

        // --- event loop -----------------------------------------------------
        let mut first_input_error: Option<String> = None;
        let idle_timeout = self.config.idle_timeout;
        let idle_budget = idle_timeout.unwrap_or_default();
        // Any event from the peer - a control frame, a file frame, a ping -
        // proves the session is alive. Nothing else does.
        let mut last_peer_activity = Instant::now();
        loop {
            let idle_deadline = last_peer_activity + idle_budget;
            tokio::select! {
                _ = &mut shutdown => break,
                _ = tokio::time::sleep_until(tokio::time::Instant::from_std(idle_deadline)), if idle_timeout.is_some() => {
                    report.closed = Some(format!(
                        "idle-timeout: no peer traffic for {}ms",
                        idle_budget.as_millis()
                    ));
                    tracing::warn!(
                        ms = idle_budget.as_millis() as u64,
                        "host session idle timeout; the peer is gone"
                    );
                    break;
                }
                event = events.recv() => {
                    let event = match event {
                        Some(event) => {
                            last_peer_activity = Instant::now();
                            event
                        }
                        None => {
                            if report.closed.is_none() {
                                report.closed = Some("session-channel-closed".to_string());
                            }
                            break;
                        }
                    };
                    match event {
                        SessionEvent::Established { .. } => {}
                        SessionEvent::ControlFrame(frame) => {
                            if frame.kind == FrameKind::File {
                                if file_tx.send(frame).await.is_err() {
                                    break;
                                }
                                continue;
                            }
                            if frame.kind != FrameKind::Control {
                                continue;
                            }
                            let message = match PeerMessage::decode(&frame.payload) {
                                Ok(message) => message,
                                Err(err) => {
                                    tracing::warn!(error = %err, "host dropped a malformed peer message");
                                    continue;
                                }
                            };
                            match message {
                                PeerMessage::Hello { .. } => {
                                    let displays = vec![DisplayInfo {
                                        index: 0,
                                        name: "Display 0".to_string(),
                                        width: self.config.capture.width,
                                        height: self.config.capture.height,
                                        refresh_mhz: self.config.capture.fps.saturating_mul(1000),
                                        primary: true,
                                        scale_factor_milli: 1000,
                                    }];
                                    let ack = PeerMessage::HelloAck {
                                        protocol_version: er_core::version::PROTOCOL_VERSION,
                                        host_name: self.config.host_name.clone(),
                                        platform: Platform::current(),
                                        app_version: self.config.app_version.clone(),
                                        capabilities: Capabilities::baseline(Platform::current()),
                                        granted: self.config.permissions,
                                        displays,
                                        video: self.config.video_profile(),
                                        requires_pin: false,
                                    };
                                    if send_peer(&control_out, &ack).await.is_err() {
                                        break;
                                    }
                                    report.hello_acked = true;
                                }
                                PeerMessage::Input { event } => {
                                    report.input_events += 1;
                                    match self.input.as_mut() {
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
                                            if first_input_error.is_none() {
                                                first_input_error =
                                                    Some("no input backend is configured".to_string());
                                            }
                                        }
                                    }
                                }
                                PeerMessage::Clipboard { update } => {
                                    report.clipboard_updates += 1;
                                    if let Some(sync) = &self.clipboard {
                                        match sync.apply_remote(&update).await {
                                            Ok(ApplyOutcome::Applied) => report.clipboard_applied += 1,
                                            Ok(_) => {}
                                            Err(err) => {
                                                tracing::debug!(code = %err.code.token(), "host rejected clipboard update");
                                            }
                                        }
                                    }
                                }
                                PeerMessage::ClipboardControl { enabled } => {
                                    if let Some(sync) = &self.clipboard {
                                        sync.set_enabled(enabled);
                                    }
                                }
                                PeerMessage::RequestKeyframe { reason } => {
                                    // A controller that joined mid-GOP (or whose
                                    // decoder was reset) cannot use P-frames.
                                    report.keyframe_requests += 1;
                                    keyframe_requests.store(true, Ordering::SeqCst);
                                    tracing::info!(
                                        %reason,
                                        "controller requested a keyframe; forcing an IDR"
                                    );
                                }
                                PeerMessage::Ping { seq, sent_us } => {
                                    let pong = PeerMessage::Pong { seq, sent_us, echo_us: now_us() };
                                    if send_peer(&control_out, &pong).await.is_err() {
                                        break;
                                    }
                                }
                                PeerMessage::End { reason } => {
                                    report.closed = Some(reason);
                                    break;
                                }
                                PeerMessage::Reject { code, message } => {
                                    report.closed = Some(format!("controller rejected: {} {message}", code.token()));
                                    break;
                                }
                                PeerMessage::Error { code, message, fatal } => {
                                    if fatal {
                                        report.closed = Some(format!("peer error: {} {message}", code.token()));
                                        break;
                                    }
                                }
                                other => {
                                    tracing::debug!(message = other.name(), "host ignored peer message");
                                }
                            }
                        }
                        SessionEvent::Closed(reason) => {
                            report.closed = Some(reason);
                            break;
                        }
                        SessionEvent::PathError(detail) => {
                            report.path_errors += 1;
                            tracing::warn!(detail, "host session path error");
                        }
                        _ => {}
                    }
                }
                event = file_event_rx.recv() => {
                    match event {
                        Some(TransferEvent::Completed {
                            path: Some(path),
                            bytes,
                            sha256,
                            resumed_from,
                            ..
                        }) => {
                            report.files_received.push(ReceivedFile {
                                path,
                                bytes,
                                sha256,
                                resumed_from,
                            });
                        }
                        Some(TransferEvent::Completed { .. }) => {}
                        Some(TransferEvent::Failed { code, message, .. }) => {
                            report.file_failures += 1;
                            tracing::warn!(code = %code.token(), message, "file transfer failed");
                        }
                        Some(_) => {}
                        None => {}
                    }
                }
            }
        }

        if let Some(message) = first_input_error {
            tracing::debug!(message, "host input injection reported failures");
        }
        tracing::debug!(
            closed = report.closed.as_deref().unwrap_or("-"),
            frames = report.video_frames_sent,
            files = report.files_received.len(),
            "host event loop ended; tearing the session down"
        );

        // --- teardown -------------------------------------------------------
        stop.store(true, Ordering::Relaxed);
        if let Some(task) = clipboard_task {
            task.abort();
        }
        if let Some(input) = self.input.as_mut() {
            if let Err(err) = input.close() {
                tracing::debug!(code = %err.code.token(), "input session close failed");
            }
        }
        drop(file_tx);
        // The receiver stops when the frame channel closes; the session closes
        // when every sender is dropped, which happens as the tasks unwind.
        let receiver_join = tokio::time::timeout(Duration::from_secs(5), receiver_task).await;
        if let Ok(Err(err)) = receiver_join {
            tracing::debug!(error = %err, "file receiver task failed");
        }
        // Drain terminal events that arrived while the loop was shutting down,
        // so a completed transfer is never lost in the report.
        while let Ok(event) = file_event_rx.try_recv() {
            match event {
                TransferEvent::Completed {
                    path: Some(path),
                    bytes,
                    sha256,
                    resumed_from,
                    ..
                } => {
                    report.files_received.push(ReceivedFile {
                        path,
                        bytes,
                        sha256,
                        resumed_from,
                    });
                }
                TransferEvent::Completed { .. } => {}
                TransferEvent::Failed { .. } => report.file_failures += 1,
                _ => {}
            }
        }
        match tokio::time::timeout(Duration::from_secs(10), media_task).await {
            Ok(Ok(Ok(run))) => {
                report.video_frames_sent = run.stats.frames_sent;
                report.video_bytes_sent = run.stats.bytes_sent;
                report.video_keyframes = run.stats.keyframes;
                report.video_forced_keyframes = run.stats.keyframe_requests;
                report.capture_source = run.source;
                report.capture_fallback = run.fallback;
            }
            Ok(Ok(Err(err))) => {
                report.media_error = Some(format!("{}: {}", err.code.token(), err.message));
            }
            Ok(Err(join)) => {
                report.media_error = Some(format!("media task panicked: {join}"));
            }
            Err(_) => {
                report.media_error = Some("media thread did not stop within 10s".to_string());
            }
        }
        if let Some(sync) = &self.clipboard {
            let stats = sync.stats();
            // The engine is the authority for the suppression evidence: both
            // numbers come from the same state machine that made the decision.
            report.clipboard_suppressed = stats.suppressed;
            report.clipboard_expected_matched = stats.expected_matched;
            if let Ok(Some(text)) = sync.read_local().await {
                report.clipboard_last_text = Some(text);
            }
        }
        tracing::debug!(
            remote = %remote,
            hello = report.hello_acked,
            input = report.input_events,
            files = report.files_received.len(),
            "host session finished"
        );
        Ok(report)
    }
}

/// What the media thread actually did.
struct HostMediaRun {
    stats: crate::HostMediaStats,
    /// Source that produced the frames.
    source: CaptureSourceKind,
    /// Why the configured source was replaced (None = configured source ran).
    fallback: Option<String>,
}

/// Outcome of opening a capture source, including the degradation record.
pub type OpenedSource = (Box<dyn FrameSource>, CaptureSourceKind, Option<String>);

/// Open the configured source, degrading platform -> synthetic when platform
/// capture is unavailable (missing TCC permission, no display, ffmpeg backend
/// error). The returned reason is what the session report exposes, so a
/// degraded session can never be mistaken for a real capture.
pub fn open_capture_source(kind: CaptureSourceKind, cfg: CaptureConfig) -> Result<OpenedSource> {
    open_capture_source_with(kind, cfg, open_source)
}

pub(crate) fn open_capture_source_with<F>(
    kind: CaptureSourceKind,
    cfg: CaptureConfig,
    open: F,
) -> Result<OpenedSource>
where
    F: Fn(CaptureSourceKind, CaptureConfig) -> Result<Box<dyn FrameSource>>,
{
    match open(kind, cfg.clone()) {
        Ok(source) => Ok((source, kind, None)),
        Err(err) if kind == CaptureSourceKind::Platform => {
            let reason = format!("{}: {}", err.code.token(), err.message);
            tracing::warn!(reason = %reason, "platform capture is unavailable; degrading to the synthetic source");
            let source = open(CaptureSourceKind::Synthetic, cfg)?;
            Ok((source, CaptureSourceKind::Synthetic, Some(reason)))
        }
        Err(err) => Err(err),
    }
}

fn open_source(kind: CaptureSourceKind, cfg: CaptureConfig) -> Result<Box<dyn FrameSource>> {
    match kind {
        CaptureSourceKind::Synthetic => Ok(Box::new(
            er_media::capture::synthetic::SyntheticSource::new(cfg)?,
        )),
        CaptureSourceKind::Platform => {
            #[cfg(target_os = "macos")]
            {
                Ok(Box::new(
                    er_media::capture::macos_ffmpeg::MacFfmpegCapture::open(cfg)?,
                ))
            }
            #[cfg(target_os = "windows")]
            {
                Ok(Box::new(
                    er_media::capture::windows_ffmpeg::WindowsFfmpegCapture::open(cfg)?,
                ))
            }
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            {
                let _ = cfg;
                Err(EasyRemoteError::new(
                    ErrorCode::MediaCaptureUnavailable,
                    "platform capture is only implemented on macOS and Windows in this build",
                ))
            }
        }
    }
}
