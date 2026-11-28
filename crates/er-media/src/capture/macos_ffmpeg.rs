//! macOS screen capture through ffmpeg's `avfoundation` input.
//!
//! Device discovery happens through [`crate::backends::ProbeReport`]: the
//! screen devices exposed by avfoundation ("Capture screen 0", "Capture screen
//! 1", ...) are enumerated with `-list_devices` and mapped to display ordinals.
//! The capture process writes raw BGRA into a pipe; a reader thread slices that
//! pipe into frames and the consumer receives them through a bounded channel,
//! so [`FrameSource::next_frame`] can honour a timeout instead of blocking
//! forever when the OS stops delivering frames (for example because the screen
//! went to sleep or the permission was revoked mid-session).
//!
//! Failure mapping:
//! * missing Screen Recording permission, ffmpeg refusing the device and the
//!   pipe closing early surface as ER-5001 / ER-5002 / ER-5003 depending on the
//!   classified stderr;
//! * configuration that cannot be honoured (odd size for NV12, fps out of
//!   range) is rejected before a process is spawned (ER-5009).
//!
//! Platform note: this backend is compiled only on macOS. Linux (`x11grab`)
//! and Windows (`gdigrab`) capture is not implemented in this crate yet; the
//! probe reports which devices exist, but no source consumes them.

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
pub const DEFAULT_FRAME_TIMEOUT: Duration = Duration::from_secs(10);

enum CaptureMessage {
    Frame {
        data: Vec<u8>,
        timestamp_us: u64,
        latency_us: u64,
    },
    Ended,
}

/// Screen capture backed by `ffmpeg -f avfoundation`.
pub struct MacFfmpegCapture {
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

impl MacFfmpegCapture {
    /// Open capture for the configured display using the probed ffmpeg.
    pub fn open(cfg: CaptureConfig) -> Result<Self> {
        cfg.validate()?;
        let report = ProbeReport::cached();
        let ffmpeg = report.ffmpeg_path().ok_or_else(|| {
            EasyRemoteError::new(
                ErrorCode::MediaCaptureUnavailable,
                "ffmpeg is required for capture but was not found",
            )
            .with_detail(report.errors.join("; "))
        })?;
        let device_index = match cfg.device_index {
            Some(index) => index,
            None => {
                let device = report.screen_device(cfg.display_index).ok_or_else(|| {
                    EasyRemoteError::new(
                        ErrorCode::MediaDisplayNotFound,
                        format!(
                            "display {} is not available for capture ({} screen devices found)",
                            cfg.display_index,
                            report
                                .devices_of(crate::backends::DeviceKind::Screen)
                                .count()
                        ),
                    )
                    .with_detail(report.errors.join("; "))
                })?;
                device.index
            }
        };
        Self::open_with_ffmpeg(ffmpeg, &cfg, device_index)
    }

    /// Open capture with an explicit ffmpeg binary and device index. Used by
    /// tests to exercise the error paths without touching a real screen.
    pub fn open_with_ffmpeg(ffmpeg: &Path, cfg: &CaptureConfig, device_index: u32) -> Result<Self> {
        cfg.validate()?;
        let command = Self::build_command(ffmpeg, cfg, device_index);
        let mut process = ChildProcess::spawn(command, crate::error::Stage::Capture, None)?;
        process
            .ensure_running(Duration::from_millis(250))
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
                backend: "ffmpeg-avfoundation",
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

    fn build_command(ffmpeg: &Path, cfg: &CaptureConfig, device_index: u32) -> Command {
        let mut command = Command::new(ffmpeg);
        command
            .arg("-hide_banner")
            .arg("-loglevel")
            .arg("warning")
            // Capture never reads stdin; keeping it attached would make ffmpeg
            // wait for a key press on some builds.
            .arg("-nostdin")
            .arg("-f")
            .arg(SCREEN_INPUT_FORMAT)
            .arg("-capture_cursor")
            .arg(if cfg.capture_cursor { "1" } else { "0" })
            .arg("-framerate")
            .arg(cfg.fps.to_string())
            .arg("-i")
            .arg(format!("{device_index}:none"))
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
                "screen recording permission was denied or revoked",
            );
            if !stderr.trim().is_empty() {
                err = err.with_detail(stderr);
            }
            return err;
        }
        ended_error("ffmpeg avfoundation", &stderr)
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

impl FrameSource for MacFfmpegCapture {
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
        // Frames the device produced but that never reached us: derive from the
        // wall clock and the configured rate.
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

impl MacFfmpegCapture {
    /// Kill the child and join the reader without deadlocking.
    ///
    /// The reader blocks in `SyncSender::send` whenever the bounded channel is
    /// full, which is exactly the state a consumer leaves behind when it stops
    /// reading (for example after its capture deadline). Joining it while the
    /// receiver is still alive would wait forever, so the receiver is dropped
    /// first: the blocked send then fails and the reader returns.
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

impl std::fmt::Debug for MacFfmpegCapture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacFfmpegCapture")
            .field("info", &self.info)
            .field("frame_timeout", &self.frame_timeout)
            .field("closed", &self.closed)
            .finish()
    }
}

impl Drop for MacFfmpegCapture {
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

    /// Build a capture source around an arbitrary program; the program must
    /// speak the raw-frame protocol (`/bin/cat` yields EOF immediately).
    fn source_from(program: &str) -> MacFfmpegCapture {
        let command = MacFfmpegCapture::build_command(Path::new(program), &test_config(), 0);
        let process = ChildProcess::spawn(command, crate::error::Stage::Capture, None).unwrap();
        MacFfmpegCapture::from_process(process, test_config())
            .unwrap()
            .with_frame_timeout(Duration::from_millis(500))
    }

    #[test]
    fn rejects_unknown_display_before_spawning() {
        let cfg = CaptureConfig {
            display_index: 200,
            ..test_config()
        };
        let err = MacFfmpegCapture::open(cfg).unwrap_err();
        assert!(
            matches!(
                err.code,
                ErrorCode::MediaDisplayNotFound | ErrorCode::MediaCaptureUnavailable
            ),
            "unexpected code {} ({})",
            err.code,
            err.message
        );
    }

    #[test]
    fn missing_binary_maps_to_5002() {
        let err =
            MacFfmpegCapture::open_with_ffmpeg(Path::new("/nonexistent/ffmpeg"), &test_config(), 0)
                .unwrap_err();
        assert_eq!(err.code, ErrorCode::MediaCaptureUnavailable);
        assert!(err.message.contains("not installed"), "{}", err.message);
    }

    #[test]
    fn invalid_config_is_rejected_by_open() {
        let cfg = CaptureConfig {
            fps: 0,
            ..test_config()
        };
        let err =
            MacFfmpegCapture::open_with_ffmpeg(Path::new("/usr/bin/true"), &cfg, 0).unwrap_err();
        assert_eq!(err.code, ErrorCode::MediaProfileUnsupported);
    }

    #[test]
    fn command_line_targets_the_probed_device() {
        let command = MacFfmpegCapture::build_command(
            Path::new("/usr/local/bin/ffmpeg"),
            &CaptureConfig {
                capture_cursor: false,
                ..test_config()
            },
            3,
        );
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().to_string())
            .collect();
        assert!(args.contains(&"avfoundation".to_string()));
        assert!(args.contains(&"3:none".to_string()));
        assert!(args.contains(&"0".to_string()));
        assert!(args.contains(&"rawvideo".to_string()));
        assert_eq!(args.last().map(String::as_str), Some("-"));
        assert!(args.iter().any(|arg| arg.starts_with("scale=320:240")));
        assert!(args
            .iter()
            .any(|arg| arg.ends_with("flags=fast_bilinear,format=bgra")));
    }

    /// Real screen capture: requires Screen Recording permission for the test
    /// runner. Run with `cargo test -p er-media -- --ignored`.
    #[test]
    #[ignore = "requires macOS Screen Recording permission"]
    fn captures_real_screen_frames() {
        let cfg = CaptureConfig {
            width: 320,
            height: 240,
            fps: 10,
            ..Default::default()
        };
        let mut source = MacFfmpegCapture::open(cfg).expect("capture must open");
        assert!(!source.info().synthetic);
        for _ in 0..3 {
            let frame = source.next_frame().expect("frame");
            assert_eq!((frame.width, frame.height), (320, 240));
            assert_eq!(frame.data.len(), 320 * 240 * 4);
        }
        assert!(source.metrics().frames_captured >= 3);
        source.close().unwrap();
        assert!(source.next_frame().is_err());
    }

    #[test]
    fn closed_source_reports_an_error() {
        let mut source = source_from("/bin/cat");
        source.close().unwrap();
        let err = source.next_frame().unwrap_err();
        assert_eq!(err.code, ErrorCode::MediaCaptureUnavailable);
    }

    #[test]
    fn early_eof_is_reported_as_capture_failure() {
        let mut source = source_from("/bin/cat");
        let err = source.next_frame().unwrap_err();
        assert_eq!(err.code, ErrorCode::MediaCaptureUnavailable);
        assert!(
            err.message.contains("stopped producing frames"),
            "{}",
            err.message
        );
    }

    #[test]
    fn zero_frames_from_a_stalled_child_times_out() {
        // A child that stays alive but writes nothing must not block forever.
        let mut child = Command::new("/bin/sh");
        child.arg("-c").arg("sleep 2");
        child.stdin(std::process::Stdio::piped());
        child.stdout(std::process::Stdio::piped());
        child.stderr(std::process::Stdio::piped());
        let process = ChildProcess::spawn(child, crate::error::Stage::Capture, None).unwrap();
        let mut source = MacFfmpegCapture::from_process(process, test_config())
            .unwrap()
            .with_frame_timeout(Duration::from_millis(100));
        let err = source.next_frame().unwrap_err();
        assert_eq!(err.code, ErrorCode::MediaCaptureUnavailable);
        assert!(err.message.contains("no frame within"), "{}", err.message);
    }

    #[test]
    fn full_frames_are_delivered_from_a_pipe() {
        // /bin/cat echoes its stdin, so send exactly one frame worth of bytes.
        let mut child = Command::new("/bin/cat");
        child.stdin(std::process::Stdio::piped());
        child.stdout(std::process::Stdio::piped());
        child.stderr(std::process::Stdio::piped());
        let mut process = ChildProcess::spawn(child, crate::error::Stage::Capture, None).unwrap();
        let mut stdin = process.take_stdin().unwrap();
        let mut source = MacFfmpegCapture::from_process(process, test_config())
            .unwrap()
            .with_frame_timeout(Duration::from_secs(2));
        let payload = vec![0x5au8; 320 * 240 * 4];
        std::io::Write::write_all(&mut stdin, &payload).unwrap();
        drop(stdin);
        let frame = source.next_frame().unwrap();
        assert_eq!(frame.data, payload);
        assert_eq!((frame.width, frame.height), (320, 240));
        assert_eq!(source.metrics().frames_captured, 1);
        // The pipe is closed now, so the next frame reports the end.
        assert!(source.next_frame().is_err());
    }

    #[test]
    fn close_does_not_deadlock_when_the_consumer_stopped_reading() {
        // A consumer that hits its capture deadline stops reading; the reader
        // thread then blocks in send because the bounded channel is full.
        // close() used to join that thread while the receiver was still alive
        // and hung forever. Regression: close() must return promptly.
        let mut child = Command::new("/bin/sh");
        child
            .arg("-c")
            .arg("while :; do head -c 307200 /dev/zero || exit 0; done");
        child.stdin(std::process::Stdio::piped());
        child.stdout(std::process::Stdio::piped());
        child.stderr(std::process::Stdio::piped());
        let process = ChildProcess::spawn(child, crate::error::Stage::Capture, None).unwrap();
        let mut source = MacFfmpegCapture::from_process(process, test_config()).unwrap();
        // Never read a frame: two slots fill up and the third send blocks.
        std::thread::sleep(Duration::from_millis(250));
        let started = Instant::now();
        source.close().expect("close returns");
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(2),
            "close() blocked for {elapsed:?} with a full capture channel"
        );
    }
}
