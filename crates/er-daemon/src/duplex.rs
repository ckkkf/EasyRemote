//! Duplex session runtimes.
//!
//! A peer session (see [er_agent::session]) only carries bytes: it knows
//! nothing about screens, input or files. These two runtimes are the production
//! glue that turns a session into a remote desktop:
//!
//! * [HostRuntime] owns capture -> encode -> video channel, input injection,
//!   clipboard receive/publish and file intake. It is what \`er-hostd\` runs.
//! * [ControllerRuntime] owns decode with real statistics, input and clipboard
//!   outbound, and file sending. It is what \`er-control\` runs.
//!
//! Both runtimes are transport-agnostic: the caller establishes the session
//! (direct path or relay) through the control plane and hands over the
//! [SessionHandle]. Nothing here retransmits media or fakes a peer.
//!
//! Platform boundary: [CaptureSourceKind::Platform] uses the macOS ffmpeg
//! capture; the synthetic source is clearly labelled and only used by tests and
//! by an explicit \`[capture] source = "synthetic"\` configuration.
//!
//! The injection boundary is the [EventPoster] trait from er-input: production
//! builds pass [er_input::PlatformPoster], tests pass a recording poster so a
//! test run never moves the real mouse.

use er_agent::session::{SessionEvent, SessionHandle};
use er_clipboard::{ApplyOutcome, ClipboardBackend, ClipboardSync};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::{DeviceId, SessionId};
use er_files::{
    run_receiver, run_sender, FileReceiver, FileSender, ReceiverConfig, SenderConfig,
    TransferEvent, TransferOutcome,
};
use er_input::{DisplayLayout, EventPoster, InputSession, RateLimitPolicy};
use er_media::capture::{CaptureConfig, FrameSource};
use er_media::decode::{Decoder, DecoderConfig, FfmpegDecoder};
use er_media::encode::{EncoderConfig, FfmpegEncoder};
use er_proto::capability::{Capabilities, DisplayInfo, Platform, SessionPermissions};
use er_proto::clipboard::{ClipboardContent, ClipboardUpdate};
use er_proto::framing::{Frame, FrameKind};
use er_proto::input::InputEvent;
use er_proto::peer::{PeerMessage, VideoProfile};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, oneshot};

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
    pub fn new(host_name: impl Into<String>, capture: CaptureConfig, encoder: EncoderConfig) -> Self {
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
                        Some(TransferEvent::Completed { path, bytes, sha256, resumed_from, .. }) => {
                            if let Some(path) = path {
                                report.files_received.push(ReceivedFile {
                                    path,
                                    bytes,
                                    sha256,
                                    resumed_from,
                                });
                            }
                        }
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
                TransferEvent::Completed { path, bytes, sha256, resumed_from, .. } => {
                    if let Some(path) = path {
                        report.files_received.push(ReceivedFile {
                            path,
                            bytes,
                            sha256,
                            resumed_from,
                        });
                    }
                }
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

fn open_capture_source_with<F>(kind: CaptureSourceKind, cfg: CaptureConfig, open: F) -> Result<OpenedSource>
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
                Ok(Box::new(er_media::capture::macos_ffmpeg::MacFfmpegCapture::open(cfg)?))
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

/// Controller-side runtime configuration.
#[derive(Debug, Clone)]
pub struct ControllerRuntimeConfig {
    pub decoder: DecoderConfig,
    pub clipboard_poll: Duration,
    /// Stop decoding after this many frames (None = until the session ends).
    pub max_frames: Option<u64>,
    /// Name this controller announces in its Hello.
    pub device_name: String,
    /// Permissions the controller asks for.
    pub requested: SessionPermissions,
}

impl Default for ControllerRuntimeConfig {
    fn default() -> Self {
        Self {
            decoder: DecoderConfig::default(),
            clipboard_poll: Duration::from_millis(200),
            max_frames: None,
            device_name: "er-control".to_string(),
            requested: SessionPermissions::control(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct ControllerStats {
    pub frames_received: u64,
    pub frames_decoded: u64,
    pub bytes_received: u64,
    pub keyframes: u64,
    pub frames_dropped: u64,
    pub width: u32,
    pub height: u32,
    pub clipboard_applied: u64,
    /// Polls the engine deliberately did not send (de-duplication + echoes).
    pub clipboard_suppressed: u64,
    /// Decoder restarts forced by a decode failure; each one asks the host for
    /// a fresh IDR.
    pub decoder_resets: u64,
    /// RequestKeyframe messages this controller sent to the host.
    pub keyframe_requests: u64,
    /// Last measured Ping/Pong round trip in microseconds (0 until measured).
    pub rtt_us: u64,
}

#[derive(Debug, Default)]
struct Counters {
    frames_received: AtomicU64,
    frames_decoded: AtomicU64,
    bytes_received: AtomicU64,
    keyframes: AtomicU64,
    frames_dropped: AtomicU64,
    width: AtomicU32,
    height: AtomicU32,
    clipboard_applied: AtomicU64,
    clipboard_suppressed: AtomicU64,
    decoder_resets: AtomicU64,
    keyframe_requests: AtomicU64,
    rtt_us: AtomicU64,
}

impl Counters {
    fn snapshot(&self) -> ControllerStats {
        ControllerStats {
            frames_received: self.frames_received.load(Ordering::Relaxed),
            frames_decoded: self.frames_decoded.load(Ordering::Relaxed),
            bytes_received: self.bytes_received.load(Ordering::Relaxed),
            keyframes: self.keyframes.load(Ordering::Relaxed),
            frames_dropped: self.frames_dropped.load(Ordering::Relaxed),
            width: self.width.load(Ordering::Relaxed),
            height: self.height.load(Ordering::Relaxed),
            clipboard_applied: self.clipboard_applied.load(Ordering::Relaxed),
            clipboard_suppressed: self.clipboard_suppressed.load(Ordering::Relaxed),
            decoder_resets: self.decoder_resets.load(Ordering::Relaxed),
            keyframe_requests: self.keyframe_requests.load(Ordering::Relaxed),
            rtt_us: self.rtt_us.load(Ordering::Relaxed),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ControllerReport {
    pub session_id: String,
    pub hello_acked: bool,
    pub host_name: String,
    pub granted: Option<SessionPermissions>,
    pub stats: ControllerStats,
    pub elapsed_ms: u64,
    pub path_errors: u64,
    pub clipboard_last_text: Option<String>,
    pub closed: Option<String>,
}

type FileSlot = Arc<Mutex<Option<mpsc::Sender<Frame>>>>;

/// Live controller session: keeps streaming while the caller sends input,
/// clipboard and files, and reports real decode statistics.
pub struct ControllerSession<B: ClipboardBackend> {
    pub session_id: SessionId,
    local_device: DeviceId,
    control_out: mpsc::Sender<Frame>,
    counters: Arc<Counters>,
    file_slot: FileSlot,
    shutdown: Option<oneshot::Sender<()>>,
    loop_task: Option<tokio::task::JoinHandle<ControllerLoopOutcome>>,
    decoder_task: Option<tokio::task::JoinHandle<Result<()>>>,
    clipboard_task: Option<tokio::task::JoinHandle<()>>,
    clipboard: Option<Arc<ClipboardSync<B>>>,
    clipboard_seq: AtomicU64,
    started: Instant,
    // Keep the otherwise-unused senders alive: dropping them closes the
    // session runner's channels and ends the session.
    _video_out: mpsc::Sender<(Vec<u8>, bool)>,
    _feedback_out: mpsc::Sender<er_proto::media::Feedback>,
}

impl<B: ClipboardBackend> ControllerSession<B> {
    pub fn stats(&self) -> ControllerStats {
        // Suppression happens on the publisher task as well as in this loop, so
        // the engine's counters are the live truth; mirror them before the
        // snapshot instead of reporting only what this task happened to see.
        if let Some(sync) = &self.clipboard {
            let stats = sync.stats();
            self.counters
                .clipboard_applied
                .store(stats.applied, Ordering::Relaxed);
            self.counters
                .clipboard_suppressed
                .store(stats.suppressed, Ordering::Relaxed);
        }
        self.counters.snapshot()
    }

    pub async fn send_peer(&self, message: &PeerMessage) -> Result<()> {
        send_peer(&self.control_out, message).await
    }

    pub async fn send_input(&self, event: InputEvent) -> Result<()> {
        self.send_peer(&PeerMessage::Input { event }).await
    }

    /// Publish a text clipboard update from this device.
    pub async fn send_clipboard_text(&self, text: &str) -> Result<ClipboardUpdate> {
        let seq = self.clipboard_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let update = ClipboardUpdate::new(
            seq,
            self.local_device,
            ClipboardContent::Text {
                text: text.to_string(),
            },
        )?;
        self.send_peer(&PeerMessage::Clipboard {
            update: update.clone(),
        })
        .await?;
        Ok(update)
    }

    /// Send one file and wait until the receiver proved the digest.
    pub async fn send_file(
        &self,
        path: impl AsRef<Path>,
        config: SenderConfig,
        timeout: Duration,
    ) -> Result<TransferOutcome> {
        let sender = FileSender::open(path.as_ref().to_path_buf(), config).await?;
        let (in_tx, in_rx) = mpsc::channel::<Frame>(256);
        {
            let mut slot = self.file_slot.lock().unwrap_or_else(|poison| poison.into_inner());
            *slot = Some(in_tx);
        }
        let (event_tx, mut event_rx) = mpsc::channel::<TransferEvent>(16);
        let control = self.control_out.clone();
        let mut task = tokio::spawn(async move { run_sender(sender, in_rx, control, event_tx).await });
        let result = tokio::time::timeout(timeout, &mut task).await;
        {
            let mut slot = self.file_slot.lock().unwrap_or_else(|poison| poison.into_inner());
            *slot = None;
        }
        match result {
            Ok(Ok(outcome)) => {
                while let Ok(event) = event_rx.try_recv() {
                    if let TransferEvent::Completed { sha256, .. } = event {
                        tracing::debug!(sha256, "file transfer verified by the receiver");
                    }
                }
                Ok(outcome?)
            }
            Ok(Err(join)) => Err(EasyRemoteError::new(
                ErrorCode::InternalError,
                format!("file sender task failed: {join}"),
            )),
            Err(_) => {
                task.abort();
                Err(EasyRemoteError::new(
                    ErrorCode::InternalError,
                    "file transfer timed out",
                ))
            }
        }
    }

    /// Wait until the decoder produced at least \`frames\` pictures.
    pub async fn wait_for_decoded_frames(&self, frames: u64, timeout: Duration) -> Result<ControllerStats> {
        let deadline = Instant::now() + timeout;
        loop {
            let stats = self.stats();
            if stats.frames_decoded >= frames {
                return Ok(stats);
            }
            if Instant::now() >= deadline {
                return Err(EasyRemoteError::new(
                    ErrorCode::InternalError,
                    format!(
                        "only {} of {frames} frames decoded before the deadline (received {})",
                        stats.frames_decoded, stats.frames_received
                    ),
                ));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// End the session and return measured statistics.
    pub async fn finish(mut self, timeout: Duration) -> Result<ControllerReport> {
        let phase = Instant::now();
        let _ = self
            .send_peer(&PeerMessage::End {
                reason: "controller-finished".to_string(),
            })
            .await;
        tracing::debug!(ms = phase.elapsed().as_millis() as u64, "controller end queued");
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        let mut outcome = ControllerLoopOutcome::default();
        if let Some(task) = self.loop_task.take() {
            match tokio::time::timeout(timeout, task).await {
                Ok(Ok(value)) => outcome = value,
                Ok(Err(join)) => {
                    tracing::warn!(error = %join, "controller loop task failed");
                }
                Err(_) => {
                    tracing::warn!("controller loop task did not stop within the deadline");
                }
            }
        }
        tracing::debug!(ms = phase.elapsed().as_millis() as u64, "controller loop joined");
        if let Some(task) = self.decoder_task.take() {
            match tokio::time::timeout(timeout, task).await {
                Ok(Ok(Ok(()))) => {}
                Ok(Ok(Err(err))) => {
                    tracing::warn!(code = %err.code.token(), "decoder task failed: {}", err.message);
                }
                Ok(Err(join)) => tracing::warn!(error = %join, "decoder task panicked"),
                Err(_) => tracing::warn!("decoder task did not stop in time"),
            }
        }
        if let Some(task) = self.clipboard_task.take() {
            task.abort();
        }
        tracing::debug!(ms = phase.elapsed().as_millis() as u64, "controller decoder joined");
        if let Some(sync) = &self.clipboard {
            if let Ok(Some(text)) = sync.read_local().await {
                outcome.clipboard_last_text = Some(text);
            }
        }
        Ok(ControllerReport {
            session_id: self.session_id.to_string(),
            hello_acked: outcome.hello_acked,
            host_name: outcome.host_name,
            granted: outcome.granted,
            stats: self.counters.snapshot(),
            elapsed_ms: self.started.elapsed().as_millis() as u64,
            path_errors: outcome.path_errors,
            clipboard_last_text: outcome.clipboard_last_text,
            closed: outcome.closed,
        })
    }
}

#[derive(Debug, Default)]
struct ControllerLoopOutcome {
    hello_acked: bool,
    host_name: String,
    granted: Option<SessionPermissions>,
    path_errors: u64,
    clipboard_last_text: Option<String>,
    closed: Option<String>,
}

/// Controller runtime builder. [\`Self::start\`] consumes a session handle.
pub struct ControllerRuntime<B: ClipboardBackend> {
    pub session_id: SessionId,
    pub local_device: DeviceId,
    pub config: ControllerRuntimeConfig,
    pub clipboard: Option<Arc<ClipboardSync<B>>>,
}

impl<B: ClipboardBackend> ControllerRuntime<B> {
    /// Start the decode thread, the clipboard publisher and the event loop.
    pub fn start(self, session: SessionHandle) -> Result<ControllerSession<B>> {
        let SessionHandle {
            mut events,
            control_out,
            video_out,
            feedback_out,
            ..
        } = session;
        let counters = Arc::new(Counters::default());

        // Announce ourselves first: the host answers with HelloAck and only
        // then starts trusting control messages from this session.
        let hello = PeerMessage::Hello {
            protocol_version: er_core::version::PROTOCOL_VERSION,
            device_name: self.config.device_name.clone(),
            platform: Platform::current(),
            app_version: er_core::version::APP_VERSION.to_string(),
            capabilities: Capabilities::baseline(Platform::current()),
            requested: self.config.requested,
        };
        let payload = hello.encode()?;
        control_out
            .try_send(Frame::new(FrameKind::Control, payload))
            .map_err(|_| {
                EasyRemoteError::new(ErrorCode::SessionExpired, "cannot send the session hello")
            })?;

        // The host has been encoding since the session opened, so this decoder
        // may join in the middle of a GOP: its first P-frames are undecodable.
        // Ask for a self-contained IDR immediately instead of waiting for the
        // natural keyframe interval.
        let start_request = PeerMessage::RequestKeyframe {
            reason: "controller-start".to_string(),
        };
        if let Ok(payload) = start_request.encode() {
            if control_out
                .try_send(Frame::new(FrameKind::Control, payload))
                .is_ok()
            {
                counters.keyframe_requests.fetch_add(1, Ordering::Relaxed);
            }
        }

        // Video bytes go to a dedicated blocking thread because ffmpeg pipes
        // are synchronous; the async loop must never block on the codec.
        let (video_tx, mut video_rx) = mpsc::channel::<Vec<u8>>(64);
        // A decode failure restarts the decoder, which then waits for an IDR; the
        // event loop turns that into a RequestKeyframe for the host.
        let (decode_event_tx, decode_event_rx) = mpsc::channel::<&'static str>(4);
        let decoder_cfg = self.config.decoder.clone();
        let decode_counters = Arc::clone(&counters);
        let decoder_task = tokio::task::spawn_blocking(move || -> Result<()> {
            let mut decoder = FfmpegDecoder::new(decoder_cfg)?;
            let mut decoded: u64 = 0;
            while let Some(data) = video_rx.blocking_recv() {
                let mut pictures = match decoder.push_data(&data) {
                    Ok(pictures) => pictures,
                    Err(err) => {
                        // A broken pipe or an unparsable stream: restart the child
                        // (which clears its SPS/PPS state) and ask the host for a
                        // fresh IDR. Losing one frame beats ending the video.
                        decode_counters.decoder_resets.fetch_add(1, Ordering::Relaxed);
                        tracing::warn!(
                            code = %err.code.token(),
                            "decoder failed; restarting and requesting a keyframe: {}",
                            err.message
                        );
                        if let Err(reset) = decoder.reset() {
                            tracing::warn!(error = %reset, "decoder restart failed");
                            break;
                        }
                        let _ = decode_event_tx.blocking_send("decoder-reset");
                        continue;
                    }
                };
                while let Some(picture) = decoder.next_frame(Duration::from_millis(2))? {
                    pictures.push(picture);
                }
                if let Some(last) = pictures.last() {
                    decode_counters.width.store(last.width, Ordering::Relaxed);
                    decode_counters.height.store(last.height, Ordering::Relaxed);
                }
                if !pictures.is_empty() {
                    decoded += pictures.len() as u64;
                    decode_counters.frames_decoded.store(decoded, Ordering::Relaxed);
                }
            }
            // Do not call Decoder::flush here: flushing drains ffmpeg's internal
            // frame buffer but can block for several seconds while the child
            // process winds down, which would delay every session teardown.
            // The pictures already produced are counted; dropping the decoder
            // kills the child immediately. run_controller_media keeps the
            // flushing path for offline use.
            decode_counters.frames_decoded.store(decoded, Ordering::Relaxed);
            Ok(())
        });

        // Clipboard publisher: local changes travel to the host.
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
                            tracing::debug!(code = %err.code.token(), "controller clipboard poll failed");
                        }
                    }
                }
            }));
        }

        let (shutdown_tx, mut shutdown_rx) = oneshot::channel();
        let file_slot: FileSlot = Arc::new(Mutex::new(None));
        let loop_counters = Arc::clone(&counters);
        let loop_file_slot = Arc::clone(&file_slot);
        let loop_clipboard = self.clipboard.clone();
        let loop_control = control_out.clone();
        let max_frames = self.config.max_frames;
        let mut decode_events = decode_event_rx;
        let loop_task = tokio::spawn(async move {
            let mut outcome = ControllerLoopOutcome::default();
            let mut ping_ticker = tokio::time::interval(Duration::from_secs(1));
            ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ping_ticker.tick().await;
            let mut ping_seq: u64 = 0;
            let mut pending_ping: Option<(u64, Instant)> = None;
            let mut decode_events_open = true;
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    reason = decode_events.recv(), if decode_events_open => {
                        match reason {
                            Some(reason) => {
                                // The decoder was restarted and is waiting for an
                                // IDR: only the host can produce one.
                                let request = PeerMessage::RequestKeyframe {
                                    reason: reason.to_string(),
                                };
                                if send_peer(&loop_control, &request).await.is_ok() {
                                    loop_counters
                                        .keyframe_requests
                                        .fetch_add(1, Ordering::Relaxed);
                                }
                            }
                            None => decode_events_open = false,
                        }
                    }
                    _ = ping_ticker.tick() => {
                        ping_seq = ping_seq.wrapping_add(1);
                        pending_ping = Some((ping_seq, Instant::now()));
                        let ping = PeerMessage::Ping { seq: ping_seq, sent_us: now_us() };
                        if send_peer(&loop_control, &ping).await.is_err() {
                            break;
                        }
                    }
                    event = events.recv() => {
                        let event = match event {
                            Some(event) => event,
                            None => break,
                        };
                        match event {
                            SessionEvent::Established { .. } => {}
                            SessionEvent::Video(frame) => {
                                loop_counters.frames_received.fetch_add(1, Ordering::Relaxed);
                                loop_counters
                                    .bytes_received
                                    .fetch_add(frame.data.len() as u64, Ordering::Relaxed);
                                if frame.keyframe {
                                    loop_counters.keyframes.fetch_add(1, Ordering::Relaxed);
                                }
                                if let Err(mpsc::error::TrySendError::Full(_)) =
                                    video_tx.try_send(frame.data)
                                {
                                    loop_counters.frames_dropped.fetch_add(1, Ordering::Relaxed);
                                }
                                if let Some(limit) = max_frames {
                                    if loop_counters.frames_decoded.load(Ordering::Relaxed) >= limit {
                                        break;
                                    }
                                }
                            }
                            SessionEvent::ControlFrame(frame) => {
                                if frame.kind == FrameKind::File {
                                    let slot = loop_file_slot
                                        .lock()
                                        .unwrap_or_else(|poison| poison.into_inner())
                                        .clone();
                                    match slot {
                                        Some(tx) => {
                                            if tx.send(frame).await.is_err() {
                                                tracing::debug!("file frame dropped: no active transfer");
                                            }
                                        }
                                        None => tracing::debug!("file frame ignored: no transfer in progress"),
                                    }
                                    continue;
                                }
                                if frame.kind != FrameKind::Control {
                                    continue;
                                }
                                let message = match PeerMessage::decode(&frame.payload) {
                                    Ok(message) => message,
                                    Err(err) => {
                                        tracing::warn!(error = %err, "controller dropped a malformed peer message");
                                        continue;
                                    }
                                };
                                match message {
                                    PeerMessage::HelloAck { host_name, granted, video, .. } => {
                                        outcome.hello_acked = true;
                                        outcome.host_name = host_name;
                                        outcome.granted = Some(granted);
                                        tracing::info!(
                                           %video.codec, video.width, video.height, video.fps,
                                            "controller negotiated the video profile"
                                        );
                                    }
                                    PeerMessage::Clipboard { update } => {
                                        if let Some(sync) = &loop_clipboard {
                                            match sync.apply_remote(&update).await {
                                                Ok(ApplyOutcome::Applied) => {
                                                    loop_counters
                                                        .clipboard_applied
                                                        .fetch_add(1, Ordering::Relaxed);
                                                }
                                                Ok(_) => {}
                                                Err(err) => tracing::debug!(
                                                    code = %err.code.token(),
                                                    "controller rejected clipboard update"
                                                ),
                                            }
                                        }
                                    }
                                    PeerMessage::ClipboardControl { enabled } => {
                                        if let Some(sync) = &loop_clipboard {
                                            sync.set_enabled(enabled);
                                        }
                                    }
                                    PeerMessage::ClipboardAck { .. } => {}
                                    PeerMessage::Pong { seq, .. } => {
                                        if let Some((pending, sent_at)) = pending_ping {
                                            if pending == seq {
                                                let micros = sent_at.elapsed().as_micros() as u64;
                                                loop_counters.rtt_us.store(micros.max(1), Ordering::Relaxed);
                                                pending_ping = None;
                                            }
                                        }
                                    }
                                    PeerMessage::Ping { seq, sent_us } => {
                                        let pong = PeerMessage::Pong { seq, sent_us, echo_us: now_us() };
                                        if send_peer(&loop_control, &pong).await.is_err() {
                                            break;
                                        }
                                    }
                                    PeerMessage::End { reason } => {
                                        outcome.closed = Some(reason);
                                        break;
                                    }
                                    PeerMessage::Error { code, message, fatal } => {
                                        if fatal {
                                            outcome.closed =
                                                Some(format!("host error: {} {message}", code.token()));
                                            break;
                                        }
                                    }
                                    other => {
                                        tracing::debug!(message = other.name(), "controller ignored peer message");
                                    }
                                }
                            }
                            SessionEvent::Closed(reason) => {
                                outcome.closed = Some(reason);
                                break;
                            }
                            SessionEvent::PathError(detail) => {
                                outcome.path_errors += 1;
                                tracing::warn!(detail, "controller session path error");
                            }
                            _ => {}
                        }
                    }
                }
            }
            outcome
        });

        Ok(ControllerSession {
            session_id: self.session_id,
            local_device: self.local_device,
            control_out,
            counters,
            file_slot,
            shutdown: Some(shutdown_tx),
            loop_task: Some(loop_task),
            decoder_task: Some(decoder_task),
            clipboard_task,
            clipboard: self.clipboard,
            clipboard_seq: AtomicU64::new(0),
            started: Instant::now(),
            _video_out: video_out,
            _feedback_out: feedback_out,
        })
    }
}

async fn send_peer(control: &mpsc::Sender<Frame>, message: &PeerMessage) -> Result<()> {
    let payload = message.encode()?;
    control
        .send(Frame::new(FrameKind::Control, payload))
        .await
        .map_err(|_| EasyRemoteError::new(ErrorCode::SessionExpired, "session closed"))
}

fn now_us() -> u64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(delta) => delta.as_micros() as u64,
        Err(_) => 0,
    }
}

/// Layout used for absolute pointer injection on a single display.
pub fn single_display_layout(width: u32, height: u32) -> DisplayLayout {
    DisplayLayout::single(width as f64, height as f64, 1.0)
}

/// Default rate limit for remote input.
pub fn default_input_policy() -> RateLimitPolicy {
    RateLimitPolicy::default()
}
#[cfg(test)]
mod capture_fallback_tests {
    use super::*;
    use er_media::PixelFormat;

    fn capture_config() -> CaptureConfig {
        CaptureConfig {
            display_index: 0,
            fps: 10,
            width: 320,
            height: 180,
            format: PixelFormat::Bgra,
            capture_cursor: false,
            device_index: None,
        }
    }

    /// A missing screen-recording permission must degrade to the synthetic
    /// source and carry the reason, never abort the session silently.
    #[test]
    fn platform_failure_degrades_to_synthetic_with_a_reason() {
        let (source, used, fallback) =
            open_capture_source_with(CaptureSourceKind::Platform, capture_config(), |kind, cfg| {
                match kind {
                    CaptureSourceKind::Platform => Err(EasyRemoteError::new(
                        ErrorCode::MediaCapturePermission,
                        "the OS denied screen recording",
                    )),
                    CaptureSourceKind::Synthetic => Ok(Box::new(
                        er_media::capture::synthetic::SyntheticSource::new(cfg).expect("synthetic"),
                    )),
                }
            })
            .expect("synthetic fallback must succeed");

        assert_eq!(used, CaptureSourceKind::Synthetic);
        assert!(
            source.info().synthetic,
            "the fallback source must identify itself as synthetic"
        );
        let reason = fallback.expect("a degraded session must record why");
        assert!(
            reason.contains("ER-5001") || reason.contains("permission"),
            "the reason must carry the ER code: {reason}"
        );
        assert!(reason.contains("screen recording"), "reason text: {reason}");
    }

    /// A configured synthetic source is never reported as a degradation.
    #[test]
    fn synthetic_source_is_not_a_fallback() {
        let (_, used, fallback) =
            open_capture_source(CaptureSourceKind::Synthetic, capture_config()).expect("synthetic");
        assert_eq!(used, CaptureSourceKind::Synthetic);
        assert!(fallback.is_none());
    }

    /// The synthetic source failing is a real error; there is nothing to fall
    /// back to.
    #[test]
    fn synthetic_failure_propagates() {
        let result = open_capture_source_with(CaptureSourceKind::Synthetic, capture_config(), |_, _| {
            Err(EasyRemoteError::new(ErrorCode::MediaCaptureUnavailable, "boom"))
        });
        // Box<dyn FrameSource> is not Debug, so match instead of expect_err.
        match result {
            Ok(_) => panic!("explicitly synthetic capture has nothing to fall back to"),
            Err(err) => assert_eq!(err.code, ErrorCode::MediaCaptureUnavailable),
        }
    }

    /// The report exposes both the used source and the reason, in JSON.
    #[test]
    fn host_report_serialises_the_degradation() {
        let report = HostReport {
            session_id: "ses_test".to_string(),
            capture_source: CaptureSourceKind::Synthetic,
            capture_fallback: Some("ER-5001: denied".to_string()),
            ..HostReport::default()
        };
        let json = serde_json::to_value(&report).expect("serialise");
        assert_eq!(json["capture_source"], "synthetic");
        assert_eq!(json["capture_fallback"], "ER-5001: denied");

        let healthy = HostReport::default();
        assert_eq!(healthy.capture_source, CaptureSourceKind::Platform);
        assert!(healthy.capture_fallback.is_none());
    }
}
