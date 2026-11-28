//! Windows screen capture through ffmpeg's `gdigrab` input.
//!
//! gdigrab addresses the whole desktop by name (`desktop`) rather than by
//! an index, so no device enumeration is needed: the probe only has to prove
//! that ffmpeg itself exists. The capture process writes raw BGRA into a pipe; a
//! reader thread slices that pipe into frames and the consumer receives them
//! through a bounded channel, so [`FrameSource::next_frame`] honours a timeout
//! instead of blocking forever when the session stops delivering frames (locked
//! workstation, RDP disconnect, secure-desktop switch).
//!
//! Failure mapping:
//! * a missing ffmpeg binary surfaces from [`ProbeReport`] as ER-5002 with the
//!   probe's own reason (the probe really runs `ffmpeg -version`);
//! * gdigrab refusing the desktop, or the pipe closing early, surfaces as
//!   ER-5002 with the classified stderr tail;
//! * configuration that cannot be honoured (odd size for NV12, fps out of
//!   range) is rejected before a process is spawned (ER-5009).
//!
//! Platform note: this backend is compiled only on Windows.

use crate::backends::{ProbeReport, SCREEN_INPUT_FORMAT};
use crate::capture::{ended_error, CaptureConfig, FrameSource, FrameSourceInfo};
use crate::frame::VideoFrame;
use crate::metrics::{CaptureMetrics, CaptureMetricsSnapshot};
use crate::process::ChildProcess;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use std::io::Read;
use std::path::Path;
use std::process::{ChildStdout, Command};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Default budget for one frame before the source reports a stall.
///
/// gdigrab is slower to produce its first frame than avfoundation (GDI blits a
/// full-screen bitmap per frame), so Windows gets a larger default.
pub const DEFAULT_FRAME_TIMEOUT: Duration = Duration::from_secs(10);

/// The gdigrab input name of the whole virtual desktop.
pub const DESKTOP_INPUT: &str = "desktop";

enum CaptureMessage {
    Frame {
        data: Vec<u8>,
        timestamp_us: u64,
        latency_us: u64,
    },
    Ended,
}

/// Screen capture backed by `ffmpeg -f gdigrab`.
pub struct WindowsFfmpegCapture {
    process: ChildProcess,
    rx: Receiver<CaptureMessage>,
    reader: Option<JoinHandle<()>>,
    cfg: CaptureConfig,
    frame_timeout: Duration,
    start: Instant,
    metrics: CaptureMetrics,
    info: FrameSourceInfo,
    closed: bool,
}

impl WindowsFfmpegCapture {
    /// Open capture for the desktop using the probed ffmpeg.
    pub fn open(cfg: CaptureConfig) -> Result<Self> {
        cfg.validate()?;
        Self::open_with_report(ProbeReport::cached(), cfg)
    }

    /// Same as [`Self::open`] with an explicit probe report, so the
    /// "ffmpeg is missing" path can be tested without touching a real screen.
    pub fn open_with_report(report: &ProbeReport, cfg: CaptureConfig) -> Result<Self> {
        cfg.validate()?;
        let ffmpeg = report.ffmpeg_path().ok_or_else(|| {
            EasyRemoteError::new(
                ErrorCode::MediaCaptureUnavailable,
                "ffmpeg is required for gdigrab capture but was not found",
            )
            .with_detail(report.errors.join("; "))
        })?;
        Self::open_with_ffmpeg(ffmpeg, &cfg, DESKTOP_INPUT)
    }

    /// Open capture with an explicit ffmpeg binary and gdigrab input name. Used
    /// by tests to exercise the error paths without touching a real screen.
    pub fn open_with_ffmpeg(ffmpeg: &Path, cfg: &CaptureConfig, input: &str) -> Result<Self> {
        cfg.validate()?;
        let command = Self::build_command(ffmpeg, cfg, input);
        let mut process = ChildProcess::spawn(command, crate::error::Stage::Capture, None)?;
        process
            .ensure_running(Duration::from_millis(500))
            .map_err(|mut err| {
                if err.code != ErrorCode::MediaCapturePermission {
                    err.code = ErrorCode::MediaCaptureUnavailable;
                }
                err
            })?;
        Self::from_process(process, cfg.clone())
    }

    fn from_process(mut process: ChildProcess, cfg: CaptureConfig) -> Result<Self> {
        let stdout = process.take_stdout().ok_or_else(|| {
            EasyRemoteError::new(
                ErrorCode::MediaCaptureUnavailable,
                "ffmpeg did not expose a stdout pipe",
            )
        })?;
        let frame_bytes = cfg
            .format
            .frame_len(cfg.width, cfg.height, cfg.width as usize * 4)
            .ok_or_else(|| {
                EasyRemoteError::new(
                    ErrorCode::MediaUnsupportedFormat,
                    format!("unsupported capture geometry {}x{}", cfg.width, cfg.height),
                )
            })?;
        let start = Instant::now();
        let (tx, rx) = mpsc::sync_channel(2);
        let reader = std::thread::Builder::new()
            .name("er-capture-reader".to_string())
            .spawn(move || read_frames(stdout, frame_bytes, start, tx))
            .map_err(|err| {
                EasyRemoteError::new(
                    ErrorCode::MediaCaptureUnavailable,
                    format!("cannot start capture reader: {err}"),
                )
            })?;
        Ok(Self {
            process,
            rx,
            reader: Some(reader),
            metrics: CaptureMetrics::new(cfg.fps),
            info: FrameSourceInfo {
                backend: "ffmpeg-gdigrab",
                width: cfg.width,
                height: cfg.height,
                fps: cfg.fps,
                format: cfg.format,
                display_index: cfg.display_index,
                synthetic: false,
            },
            cfg,
            frame_timeout: DEFAULT_FRAME_TIMEOUT,
            start,
            closed: false,
        })
    }

    /// Override how long [`FrameSource::next_frame`] waits for one frame.
    pub fn with_frame_timeout(mut self, timeout: Duration) -> Self {
        self.frame_timeout = timeout;
        self
    }

    /// The argv used to drive gdigrab: `-f gdigrab -framerate N -i desktop`
    /// with raw BGRA on stdout.
    pub fn build_command(ffmpeg: &Path, cfg: &CaptureConfig, input: &str) -> Command {
        let mut command = Command::new(ffmpeg);
        command
            .arg("-hide_banner")
            .arg("-loglevel")
            .arg("warning")
            // Capture never reads stdin; an attached console would make ffmpeg
            // wait for input on some builds.
            .arg("-nostdin")
            .arg("-f")
            .arg(SCREEN_INPUT_FORMAT)
            // gdigrab's own cursor switch; avfoundation spells it differently.
            .arg("-draw_mouse")
            .arg(if cfg.capture_cursor { "1" } else { "0" })
            .arg("-framerate")
            .arg(cfg.fps.to_string())
            .arg("-i")
            .arg(input)
            .arg("-vf")
            .arg(format!(
                "scale={}:{}:flags=fast_bilinear,format={}",
                cfg.width,
                cfg.height,
                cfg.format.rawvideo_name()
            ))
            .arg("-an")
            .arg("-f")
            .arg("rawvideo")
            .arg("-pix_fmt")
            .arg(cfg.format.rawvideo_name())
            .arg("-");
        command
    }

    /// Wall-clock timestamp of the last delivered frame, in microseconds since
    /// capture start.
    pub fn elapsed_us(&self) -> u64 {
        self.start.elapsed().as_micros() as u64
    }

    fn frame_error(&self) -> EasyRemoteError {
        let stderr = self.process.stderr_text();
        if crate::error::classify_ffmpeg_stderr(&stderr) == Some(ErrorCode::MediaCapturePermission)
        {
            let mut err = EasyRemoteError::new(
                ErrorCode::MediaCapturePermission,
                "the desktop refused gdigrab capture (secure desktop or policy)",
            );
            if !stderr.trim().is_empty() {
                err = err.with_detail(stderr);
            }
            return err;
        }
        ended_error("ffmpeg gdigrab", &stderr)
    }
}

fn read_frames(
    mut stdout: ChildStdout,
    frame_bytes: usize,
    start: Instant,
    tx: SyncSender<CaptureMessage>,
) {
    loop {
        let mut buffer = vec![0u8; frame_bytes];
        let read_started = Instant::now();
        match stdout.read_exact(&mut buffer) {
            Ok(()) => {
                let latency_us = read_started.elapsed().as_micros() as u64;
                let timestamp_us = start.elapsed().as_micros() as u64;
                if tx
                    .send(CaptureMessage::Frame {
                        data: buffer,
                        timestamp_us,
                        latency_us,
                    })
                    .is_err()
                {
                    return;
                }
            }
            Err(_) => {
                let _ = tx.send(CaptureMessage::Ended);
                return;
            }
        }
    }
}

impl FrameSource for WindowsFfmpegCapture {
    fn next_frame(&mut self) -> Result<VideoFrame> {
        if self.closed {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaCaptureUnavailable,
                "capture is closed",
            ));
        }
        let message = match self.rx.recv_timeout(self.frame_timeout) {
            Ok(message) => message,
            Err(RecvTimeoutError::Timeout) => {
                let mut err = EasyRemoteError::new(
                    ErrorCode::MediaCaptureUnavailable,
                    format!("no frame within {} ms", self.frame_timeout.as_millis()),
                );
                let stderr = self.process.stderr_text();
                if !stderr.trim().is_empty() {
                    err = err.with_detail(stderr);
                }
                return Err(err);
            }
            Err(RecvTimeoutError::Disconnected) => return Err(self.frame_error()),
        };
        let CaptureMessage::Frame {
            data,
            timestamp_us,
            latency_us,
        } = message
        else {
            return Err(self.frame_error());
        };
        let expected = timestamp_us / self.cfg.frame_duration_us().max(1) + 1;
        let delivered = self.metrics.frames() + 1;
        if expected > delivered {
            self.metrics.record_dropped(expected - delivered);
        }
        self.metrics.record_frame(latency_us, timestamp_us);
        VideoFrame::new(
            self.cfg.width,
            self.cfg.height,
            self.cfg.width as usize * 4,
            self.cfg.format,
            data,
            timestamp_us,
            self.cfg.display_index,
        )
    }

    fn info(&self) -> FrameSourceInfo {
        self.info
    }

    fn metrics(&self) -> CaptureMetricsSnapshot {
        self.metrics.snapshot()
    }

    fn close(&mut self) -> Result<()> {
        self.shutdown();
        Ok(())
    }
}

impl WindowsFfmpegCapture {
    /// Kill the child and join the reader without deadlocking.
    ///
    /// The reader blocks in `SyncSender::send` whenever the bounded channel is
    /// full, which is the state a consumer leaves behind when it stops reading.
    /// The receiver is dropped first so the blocked send fails and the reader
    /// returns.
    fn shutdown(&mut self) {
        self.closed = true;
        self.process.kill();
        let (_never_sent, placeholder) = mpsc::channel();
        let previous = std::mem::replace(&mut self.rx, placeholder);
        drop(previous);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

impl std::fmt::Debug for WindowsFfmpegCapture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowsFfmpegCapture")
            .field("info", &self.info)
            .field("frame_timeout", &self.frame_timeout)
            .field("closed", &self.closed)
            .finish()
    }
}

impl Drop for WindowsFfmpegCapture {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config() -> CaptureConfig {
        CaptureConfig {
            width: 320,
            height: 240,
            fps: 30,
            ..Default::default()
        }
    }

    fn args_of(cfg: &CaptureConfig, input: &str) -> Vec<String> {
        WindowsFfmpegCapture::build_command(Path::new("C:\\ffmpeg\\bin\\ffmpeg.exe"), cfg, input)
            .get_args()
            .map(|arg| arg.to_string_lossy().to_string())
            .collect()
    }

    #[test]
    fn command_line_uses_gdigrab_desktop_and_bgra_rawvideo() {
        let args = args_of(&test_config(), DESKTOP_INPUT);
        // gdigrab is addressed by name, not by an ordinal.
        let format_at = args
            .iter()
            .position(|arg| arg == "-f")
            .expect("-f must be present");
        assert_eq!(args[format_at + 1], "gdigrab");
        let framerate_at = args
            .iter()
            .position(|arg| arg == "-framerate")
            .expect("-framerate must be present");
        assert_eq!(args[framerate_at + 1], "30");
        let input_at = args
            .iter()
            .position(|arg| arg == "-i")
            .expect("-i must be present");
        assert_eq!(args[input_at + 1], "desktop");
        // Raw BGRA on stdout, no container.
        let pix_at = args
            .iter()
            .position(|arg| arg == "-pix_fmt")
            .expect("-pix_fmt must be present");
        assert_eq!(args[pix_at + 1], "bgra");
        assert!(args.windows(2).any(|pair| pair == ["-f", "rawvideo"]));
        assert_eq!(args.last().map(String::as_str), Some("-"));
        assert!(args.iter().any(|arg| arg.starts_with("scale=320:240")));
        assert!(args
            .iter()
            .any(|arg| arg.ends_with("flags=fast_bilinear,format=bgra")));
    }

    #[test]
    fn cursor_switch_follows_the_config() {
        let shown = args_of(&test_config(), DESKTOP_INPUT);
        let draw_at = shown
            .iter()
            .position(|arg| arg == "-draw_mouse")
            .expect("-draw_mouse must be present");
        assert_eq!(shown[draw_at + 1], "1");

        let hidden = args_of(
            &CaptureConfig {
                capture_cursor: false,
                ..test_config()
            },
            DESKTOP_INPUT,
        );
        let draw_at = hidden
            .iter()
            .position(|arg| arg == "-draw_mouse")
            .expect("-draw_mouse must be present");
        assert_eq!(hidden[draw_at + 1], "0");
    }

    #[test]
    fn probe_without_ffmpeg_reports_unavailable_with_the_probe_reason() {
        // A report where the probe could not find ffmpeg, as produced on a
        // machine without the binary.
        let report = ProbeReport::detect(Some(Path::new("C:\\nope\\ffmpeg.exe")));
        assert!(report.ffmpeg.is_none());
        let err = WindowsFfmpegCapture::open_with_report(&report, test_config())
            .expect_err("capture must refuse to start without ffmpeg");
        assert_eq!(err.code, ErrorCode::MediaCaptureUnavailable);
        assert!(
            err.message.contains("not found"),
            "unexpected message: {}",
            err.message
        );
        // The reason comes from the probe, not from a hard-coded string.
        let detail = err.detail.unwrap_or_default();
        assert!(
            detail.contains("does not exist") || detail.contains("not found"),
            "unexpected detail: {detail}"
        );
    }

    #[test]
    fn missing_binary_is_rejected_when_the_process_is_spawned() {
        let err = WindowsFfmpegCapture::open_with_ffmpeg(
            Path::new("C:\\nonexistent\\ffmpeg.exe"),
            &test_config(),
            DESKTOP_INPUT,
        )
        .expect_err("a missing binary must fail");
        assert_eq!(err.code, ErrorCode::MediaCaptureUnavailable);
        assert!(err.message.contains("not installed"), "{}", err.message);
    }

    #[test]
    fn invalid_config_is_rejected_before_spawning() {
        let cfg = CaptureConfig {
            fps: 0,
            ..test_config()
        };
        let err = WindowsFfmpegCapture::open_with_ffmpeg(
            Path::new("C:\\Windows\\System32\\cmd.exe"),
            &cfg,
            DESKTOP_INPUT,
        )
        .expect_err("fps 0 must be rejected");
        assert_eq!(err.code, ErrorCode::MediaProfileUnsupported);
    }
}
