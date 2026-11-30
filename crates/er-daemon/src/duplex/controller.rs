//! 主控端运行时：解码 + 真实统计、输入与剪贴板出站、文件发送。
//!
//! 边界：解码后端来自 er-media，输入编码来自 er-input；本模块只负责把它们接到会话通道上，
//! 并把测到的数字（帧数、码率、RTT）如实统计出来，不编造指标。

use er_agent::session::{SessionEvent, SessionHandle};
use er_clipboard::{ApplyOutcome, ClipboardBackend, ClipboardSync};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::{DeviceId, SessionId};
use er_files::{run_sender, FileSender, SenderConfig, TransferEvent, TransferOutcome};
use er_input::{DisplayLayout, RateLimitPolicy};
use er_media::decode::{Decoder, DecoderConfig, FfmpegDecoder};
use er_proto::capability::{Capabilities, Platform, SessionPermissions};
use er_proto::clipboard::{ClipboardContent, ClipboardUpdate};
use er_proto::framing::{Frame, FrameKind};
use er_proto::input::InputEvent;
use er_proto::peer::PeerMessage;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

use super::{now_us, send_peer};

/// 主控端运行时配置。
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
            let mut slot = self
                .file_slot
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            *slot = Some(in_tx);
        }
        let (event_tx, mut event_rx) = mpsc::channel::<TransferEvent>(16);
        let control = self.control_out.clone();
        let mut task =
            tokio::spawn(async move { run_sender(sender, in_rx, control, event_tx).await });
        let result = tokio::time::timeout(timeout, &mut task).await;
        {
            let mut slot = self
                .file_slot
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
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
    pub async fn wait_for_decoded_frames(
        &self,
        frames: u64,
        timeout: Duration,
    ) -> Result<ControllerStats> {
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
        tracing::debug!(
            ms = phase.elapsed().as_millis() as u64,
            "controller end queued"
        );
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
        tracing::debug!(
            ms = phase.elapsed().as_millis() as u64,
            "controller loop joined"
        );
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
        tracing::debug!(
            ms = phase.elapsed().as_millis() as u64,
            "controller decoder joined"
        );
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
                        decode_counters
                            .decoder_resets
                            .fetch_add(1, Ordering::Relaxed);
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
                    decode_counters
                        .frames_decoded
                        .store(decoded, Ordering::Relaxed);
                }
            }
            // Do not call Decoder::flush here: flushing drains ffmpeg's internal
            // frame buffer but can block for several seconds while the child
            // process winds down, which would delay every session teardown.
            // The pictures already produced are counted; dropping the decoder
            // kills the child immediately. run_controller_media keeps the
            // flushing path for offline use.
            decode_counters
                .frames_decoded
                .store(decoded, Ordering::Relaxed);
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

/// Layout used for absolute pointer injection on a single display.
pub fn single_display_layout(width: u32, height: u32) -> DisplayLayout {
    DisplayLayout::single(width as f64, height as f64, 1.0)
}

/// Default rate limit for remote input.
pub fn default_input_policy() -> RateLimitPolicy {
    RateLimitPolicy::default()
}
