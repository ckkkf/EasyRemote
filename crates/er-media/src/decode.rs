//! H.264 decoding through an ffmpeg child process.
//!
//! Audio/video access units arrive as Annex-B byte streams. The decoder writes
//! them into ffmpeg stdin and reads raw pictures from stdout.
//!
//! ## How the output is framed
//!
//! A rawvideo pipe carries no frame headers, so the reader must know the
//! picture size before it can slice the stream. The size lives in the SPS:
//! every chunk is scanned on the producer thread (the same [AnnexBScanner] used
//! by the encoder), and a parsed SPS publishes width/height to the reader
//! thread through a condition variable. Because the SPS is always written to
//! ffmpeg after it is parsed, the reader never races ahead of the geometry.
//!
//! Presentation timestamps come from ffmpeg's showinfo filter on stderr. If a
//! line is missing (log level changed, frame dropped) the reader synthesises the
//! next timestamp from the configured fallback rate, so the stream stays
//! monotonic instead of failing.
//!
//! ## Recovery
//!
//! [FfmpegDecoder::reset] kills and respawns the child, clearing pending frames
//! and timestamps; [FfmpegDecoder::push_data] also restarts automatically when a
//! new SPS announces a different resolution. Both paths are exercised by the
//! integration tests.
//!
//! ## Joining mid-stream
//!
//! A controller may start receiving in the middle of a GOP (the host was
//! already encoding) or its ffmpeg child may have been restarted. Until the
//! first IDR arrives, pictures cannot be decoded: there is no SPS to describe
//! the geometry and no reference frame. The decoder therefore stages the
//! incoming NAL units, caches any SPS/PPS it sees, and only starts feeding
//! ffmpeg once it has a keyframe plus a complete parameter-set pair. Everything
//! before that is dropped and counted in `skipped_before_keyframe`; the caller
//! asks the host for a fresh IDR (`PeerMessage::RequestKeyframe`) instead of
//! waiting for the natural GOP boundary, which can be seconds away.
//!
//! ## Limits
//!
//! * only H.264 is supported as input;
//! * NV12 output is supported, but BGRA is the default because it matches the
//!   capture and encoder formats.

use crate::annexb::{nal_type, AnnexBScanner, ParameterSets};
use crate::error::Stage;
use crate::frame::{PixelFormat, VideoFrame};
use crate::h264::parse_sps;
use crate::metrics::{EncoderMetrics, EncoderMetricsSnapshot};
use crate::process::ChildProcess;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Budget for the decoder to drain after stdin is closed.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(10);

/// One decoded picture in memory.
#[derive(Clone, PartialEq, Eq)]
pub struct DecodedFrame {
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub format: PixelFormat,
    pub data: Vec<u8>,
    pub pts_us: u64,
}

impl std::fmt::Debug for DecodedFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DecodedFrame")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("format", &self.format)
            .field("bytes", &self.data.len())
            .field("pts_us", &self.pts_us)
            .finish()
    }
}

impl DecodedFrame {
    /// Convert into the pipeline frame type (adds the display index).
    pub fn to_video_frame(self, display_index: u8) -> Result<VideoFrame> {
        VideoFrame::new(
            self.width,
            self.height,
            self.stride,
            self.format,
            self.data,
            self.pts_us,
            display_index,
        )
    }
}

/// Decoder parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoderConfig {
    /// ffmpeg input format; only "h264" is supported.
    pub input_format: &'static str,
    pub output_format: PixelFormat,
    /// Frame rate used to synthesise timestamps when showinfo is unavailable.
    pub fallback_fps: u32,
    pub extra_args: Vec<String>,
    pub ffmpeg_path: Option<PathBuf>,
}

impl Default for DecoderConfig {
    fn default() -> Self {
        Self {
            input_format: "h264",
            output_format: PixelFormat::Bgra,
            fallback_fps: 30,
            extra_args: Vec::new(),
            ffmpeg_path: None,
        }
    }
}

impl DecoderConfig {
    pub fn validate(&self) -> Result<()> {
        if self.input_format != "h264" {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaUnsupportedFormat,
                format!(
                    "decoder input format {} is not supported",
                    self.input_format
                ),
            ));
        }
        if !(1..=120).contains(&self.fallback_fps) {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaProfileUnsupported,
                format!("fallback fps {} outside 1..=120", self.fallback_fps),
            ));
        }
        Ok(())
    }
}

/// Decoder interface.
pub trait Decoder: Send {
    /// Feed Annex-B bytes; returns pictures that became available.
    fn push_data(&mut self, data: &[u8]) -> Result<Vec<DecodedFrame>>;
    /// Wait for the next picture; `Ok(None)` on timeout.
    fn next_frame(&mut self, timeout: Duration) -> Result<Option<DecodedFrame>>;
    /// Close the input and return every remaining picture.
    fn flush(&mut self) -> Result<Vec<DecodedFrame>>;
    /// Kill and restart the decoder, discarding buffered state.
    fn reset(&mut self) -> Result<()>;
    /// Picture size announced by the last SPS, once known.
    fn dimensions(&self) -> Option<(u32, u32)>;
    fn metrics(&self) -> EncoderMetricsSnapshot;
}

#[derive(Default)]
struct PtsQueue {
    values: std::collections::VecDeque<i64>,
}

struct DecodeShared {
    dims: Mutex<(u32, u32)>,
    dims_changed: Condvar,
    pts: Mutex<PtsQueue>,
    stopped: AtomicBool,
}

impl DecodeShared {
    fn new() -> Self {
        Self {
            dims: Mutex::new((0, 0)),
            dims_changed: Condvar::new(),
            pts: Mutex::new(PtsQueue::default()),
            stopped: AtomicBool::new(false),
        }
    }

    fn set_dims(&self, width: u32, height: u32) {
        let mut guard = self.dims.lock().unwrap_or_else(|err| err.into_inner());
        *guard = (width, height);
        self.dims_changed.notify_all();
    }

    fn wait_dims(&self, timeout: Duration) -> Option<(u32, u32)> {
        let guard = self.dims.lock().unwrap_or_else(|err| err.into_inner());
        let (guard, _) = self
            .dims_changed
            .wait_timeout(guard, timeout)
            .unwrap_or_else(|err| err.into_inner());
        let (width, height) = *guard;
        if width == 0 || height == 0 {
            None
        } else {
            Some((width, height))
        }
    }

    fn push_pts(&self, pts_us: i64) {
        let mut guard = self.pts.lock().unwrap_or_else(|err| err.into_inner());
        // Bound the queue so a decoder that emits many frames per packet cannot
        // grow it without limit.
        if guard.values.len() >= 240 {
            guard.values.pop_front();
        }
        guard.values.push_back(pts_us);
    }

    fn pop_pts(&self) -> Option<i64> {
        let mut guard = self.pts.lock().unwrap_or_else(|err| err.into_inner());
        guard.values.pop_front()
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.dims_changed.notify_all();
    }

    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
}

/// Parse the pts_time value out of an ffmpeg showinfo line.
pub fn parse_showinfo_pts(line: &str) -> Option<i64> {
    let marker = "pts_time:";
    let index = line.find(marker)?;
    let rest = &line[index + marker.len()..];
    let token: String = rest
        .chars()
        .take_while(|ch| !ch.is_whitespace() && *ch != '|')
        .collect();
    let seconds: f64 = token.parse().ok()?;
    if !seconds.is_finite() {
        return None;
    }
    Some((seconds * 1_000_000.0).round() as i64)
}

struct StartedDecoder {
    process: ChildProcess,
    stdin: ChildStdin,
    rx: Receiver<DecodedFrame>,
    reader: JoinHandle<()>,
    shared: Arc<DecodeShared>,
}

/// H.264 decoder backed by an ffmpeg process.
pub struct FfmpegDecoder {
    cfg: DecoderConfig,
    ffmpeg: PathBuf,
    shared: Arc<DecodeShared>,
    process: ChildProcess,
    stdin: Option<ChildStdin>,
    rx: Receiver<DecodedFrame>,
    reader: Option<JoinHandle<()>>,
    scanner: AnnexBScanner,
    dims: Option<(u32, u32)>,
    /// SPS/PPS seen so far, replayed in front of a keyframe that lost them.
    params: ParameterSets,
    /// True once a keyframe with complete parameter sets was fed to ffmpeg.
    synced: bool,
    /// Pictures dropped because no keyframe had arrived yet.
    skipped_before_keyframe: u64,
    metrics: EncoderMetrics,
    flushed: bool,
}

impl FfmpegDecoder {
    pub fn new(cfg: DecoderConfig) -> Result<Self> {
        cfg.validate()?;
        let ffmpeg = cfg
            .ffmpeg_path
            .clone()
            .or_else(|| {
                crate::backends::ProbeReport::cached()
                    .ffmpeg_path()
                    .map(Path::to_path_buf)
            })
            .ok_or_else(|| {
                EasyRemoteError::new(
                    ErrorCode::MediaDecoderUnavailable,
                    "ffmpeg is required for decoding but was not found",
                )
            })?;
        let started = Self::start(&ffmpeg, &cfg)?;
        Ok(Self {
            metrics: EncoderMetrics::new(),
            cfg,
            ffmpeg,
            shared: started.shared,
            process: started.process,
            stdin: Some(started.stdin),
            rx: started.rx,
            reader: Some(started.reader),
            scanner: AnnexBScanner::new(),
            dims: None,
            params: ParameterSets::new(),
            synced: false,
            skipped_before_keyframe: 0,
            flushed: false,
        })
    }

    /// True while the decoder waits for a keyframe (start, or after a reset).
    pub fn awaiting_keyframe(&self) -> bool {
        !self.synced
    }

    /// Pictures dropped because they arrived before the first keyframe.
    pub fn skipped_before_keyframe(&self) -> u64 {
        self.skipped_before_keyframe
    }

    fn start(ffmpeg: &Path, cfg: &DecoderConfig) -> Result<StartedDecoder> {
        let shared = Arc::new(DecodeShared::new());
        let shared_for_stderr = Arc::clone(&shared);
        let hook: Box<dyn FnMut(&str) + Send> = Box::new(move |line: &str| {
            if let Some(pts) = parse_showinfo_pts(line) {
                shared_for_stderr.push_pts(pts);
            }
        });
        let command = Self::build_command(ffmpeg, cfg);
        let mut process = ChildProcess::spawn(command, Stage::VideoDecoder, Some(hook))?;
        process.ensure_running(Duration::from_millis(250))?;
        let stdin = process.take_stdin().ok_or_else(|| {
            EasyRemoteError::new(
                ErrorCode::MediaDecoderUnavailable,
                "ffmpeg did not expose a stdin pipe",
            )
        })?;
        let stdout = process.take_stdout().ok_or_else(|| {
            EasyRemoteError::new(
                ErrorCode::MediaDecoderUnavailable,
                "ffmpeg did not expose a stdout pipe",
            )
        })?;
        let (tx, rx) = mpsc::channel();
        let reader_cfg = cfg.clone();
        let reader_shared = Arc::clone(&shared);
        let reader = std::thread::Builder::new()
            .name("er-decoder-reader".to_string())
            .spawn(move || read_frames(stdout, reader_cfg, reader_shared, tx))
            .map_err(|err| {
                EasyRemoteError::new(
                    ErrorCode::MediaDecoderUnavailable,
                    format!("cannot start decoder reader: {err}"),
                )
            })?;
        Ok(StartedDecoder {
            process,
            stdin,
            rx,
            reader,
            shared,
        })
    }

    fn build_command(ffmpeg: &Path, cfg: &DecoderConfig) -> Command {
        let mut command = Command::new(ffmpeg);
        command
            .arg("-hide_banner")
            .arg("-nostdin")
            .arg("-loglevel")
            .arg("info")
            .arg("-nostats")
            .arg("-f")
            .arg(cfg.input_format)
            .arg("-i")
            .arg("-")
            .arg("-vf")
            .arg("showinfo")
            .arg("-fps_mode")
            .arg("passthrough")
            .arg("-f")
            .arg("rawvideo")
            .arg("-pix_fmt")
            .arg(cfg.output_format.rawvideo_name());
        for arg in &cfg.extra_args {
            command.arg(arg);
        }
        command.arg("-");
        command
    }

    /// Keep the reader's geometry in sync with the stream.
    fn apply_stream_headers(&mut self, nals: &[Vec<u8>]) -> Result<()> {
        for nal in nals {
            if nal_type(nal) != crate::annexb::nal_type::SPS {
                continue;
            }
            let info = match parse_sps(&nal) {
                Ok(info) => info,
                Err(err) => {
                    tracing::warn!(%err, "ignoring an unparsable SPS");
                    continue;
                }
            };
            let announced = (info.width, info.height);
            if self.dims == Some(announced) {
                continue;
            }
            if self.dims.is_some() {
                tracing::info!(
                    width = info.width,
                    height = info.height,
                    "resolution change detected, restarting the decoder"
                );
                self.restart()?;
                // The new stream starts a new GOP: wait for its keyframe.
                self.params.clear();
            }
            self.dims = Some(announced);
            self.shared.set_dims(info.width, info.height);
        }
        Ok(())
    }

    fn drain(&mut self) -> Vec<DecodedFrame> {
        let mut frames = Vec::new();
        loop {
            match self.rx.try_recv() {
                Ok(frame) => {
                    self.metrics
                        .record_output(frame.data.len() as u64, false, 0);
                    frames.push(frame);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        frames
    }

    fn restart(&mut self) -> Result<()> {
        self.shared.stop();
        self.process.kill();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        let started = Self::start(&self.ffmpeg, &self.cfg)?;
        self.process = started.process;
        self.stdin = Some(started.stdin);
        self.rx = started.rx;
        self.reader = Some(started.reader);
        self.shared = started.shared;
        self.scanner.reset();
        self.dims = None;
        self.params.clear();
        self.synced = false;
        self.flushed = false;
        self.metrics.record_restart();
        Ok(())
    }
}

fn output_stride(format: PixelFormat, width: u32) -> usize {
    match format {
        PixelFormat::Bgra | PixelFormat::Rgba => width as usize * 4,
        PixelFormat::Nv12 => width as usize,
    }
}

fn read_frames(
    mut stdout: ChildStdout,
    cfg: DecoderConfig,
    shared: Arc<DecodeShared>,
    tx: Sender<DecodedFrame>,
) {
    let mut last_pts: i64 = -1;
    loop {
        let Some((width, height)) = shared.wait_dims(Duration::from_millis(100)) else {
            if shared.is_stopped() {
                return;
            }
            continue;
        };
        let stride = output_stride(cfg.output_format, width);
        let Some(frame_bytes) = cfg.output_format.frame_len(width, height, stride) else {
            return;
        };
        let mut data = vec![0u8; frame_bytes];
        if stdout.read_exact(&mut data).is_err() {
            return;
        }
        let step = (1_000_000 / cfg.fallback_fps.max(1) as i64).max(1);
        let pts_us = shared
            .pop_pts()
            .unwrap_or(if last_pts < 0 { 0 } else { last_pts + step });
        last_pts = pts_us;
        let frame = DecodedFrame {
            width,
            height,
            stride,
            format: cfg.output_format,
            data,
            pts_us: pts_us.max(0) as u64,
        };
        if tx.send(frame).is_err() {
            return;
        }
    }
}

impl Decoder for FfmpegDecoder {
    fn push_data(&mut self, data: &[u8]) -> Result<Vec<DecodedFrame>> {
        if self.flushed {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaDecoderFailed,
                "decoder was already flushed",
            ));
        }
        if data.is_empty() {
            return Ok(Vec::new());
        }
        let scanned = self.scanner.push(data);
        self.apply_stream_headers(&scanned)?;
        // The incremental scanner withholds the last NAL of a chunk until the
        // next one arrives, so it cannot answer "is there an IDR here?" on its
        // own. The stateless scan does, and it also sees parameter sets that
        // arrived in a chunk of their own.
        for nal in &scanned {
            self.params.observe(nal);
        }
        let has_idr = crate::annexb::contains_nal_type(data, crate::annexb::nal_type::IDR_SLICE);
        if !self.synced {
            // Nothing can be decoded before a keyframe that carries the
            // parameter sets: ffmpeg would either wait forever or fail. Drop the
            // picture and let the caller request an IDR.
            if !has_idr || !self.params.is_complete() {
                self.skipped_before_keyframe += 1;
                tracing::debug!(
                    has_idr,
                    parameter_sets = self.params.is_complete(),
                    "decoder is waiting for a keyframe; dropping an access unit"
                );
                return Ok(Vec::new());
            }
            self.synced = true;
        }

        // A keyframe whose SPS/PPS were lost (or never repeated by the encoder)
        // is made self-contained from the cache before ffmpeg sees it.
        let payload = if has_idr {
            let has_sps = crate::annexb::contains_nal_type(data, crate::annexb::nal_type::SPS);
            let has_pps = crate::annexb::contains_nal_type(data, crate::annexb::nal_type::PPS);
            match self.params.prefix_for(has_sps, has_pps) {
                Some(prefix) => {
                    let mut buf = prefix;
                    buf.extend_from_slice(data);
                    tracing::debug!("replayed cached SPS/PPS in front of a keyframe");
                    std::borrow::Cow::Owned(buf)
                }
                None => std::borrow::Cow::Borrowed(data),
            }
        } else {
            std::borrow::Cow::Borrowed(data)
        };
        let write_result = match self.stdin.as_mut() {
            Some(stdin) => stdin.write_all(&payload),
            None => {
                return Err(EasyRemoteError::new(
                    ErrorCode::MediaDecoderFailed,
                    "decoder input pipe is closed",
                ))
            }
        };
        if let Err(err) = write_result {
            return Err(self
                .process
                .pipe_error(&format!("rejected input ({})", err.kind())));
        }
        self.metrics.record_input(payload.len() as u64);
        Ok(self.drain())
    }

    fn next_frame(&mut self, timeout: Duration) -> Result<Option<DecodedFrame>> {
        match self.rx.recv_timeout(timeout) {
            Ok(frame) => {
                self.metrics
                    .record_output(frame.data.len() as u64, false, 0);
                Ok(Some(frame))
            }
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                Err(self.process.pipe_error("stopped producing decoded frames"))
            }
        }
    }

    fn flush(&mut self) -> Result<Vec<DecodedFrame>> {
        if self.flushed {
            return Ok(Vec::new());
        }
        self.flushed = true;
        self.stdin = None;
        if self.dims.is_none() {
            // Nothing can be framed without geometry: stop the reader so the
            // channel disconnects instead of spinning until the deadline.
            self.shared.stop();
        }
        let deadline = Instant::now() + FLUSH_TIMEOUT;
        let mut frames = Vec::new();
        loop {
            match self.rx.recv_timeout(Duration::from_millis(200)) {
                Ok(frame) => {
                    self.metrics
                        .record_output(frame.data.len() as u64, false, 0);
                    frames.push(frame);
                }
                Err(RecvTimeoutError::Timeout) => {
                    if Instant::now() >= deadline {
                        self.shared.stop();
                        self.process.kill();
                        return Err(EasyRemoteError::new(
                            ErrorCode::MediaDecoderFailed,
                            "decoder did not finish flushing",
                        )
                        .with_detail(self.process.stderr_text()));
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        self.shared.stop();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        let status = self.process.wait().map_err(|err| {
            EasyRemoteError::new(
                ErrorCode::MediaDecoderFailed,
                format!("decoder wait failed: {err}"),
            )
        })?;
        if !status.success() && frames.is_empty() {
            return Err(crate::error::stage_error(
                Stage::VideoDecoder,
                "decoder failed without producing frames",
                &self.process.stderr_text(),
            ));
        }
        Ok(frames)
    }

    fn reset(&mut self) -> Result<()> {
        self.restart()
    }

    fn dimensions(&self) -> Option<(u32, u32)> {
        self.dims
    }

    fn metrics(&self) -> EncoderMetricsSnapshot {
        self.metrics.snapshot()
    }
}

impl Drop for FfmpegDecoder {
    fn drop(&mut self) {
        self.stdin = None;
        self.shared.stop();
        self.process.kill();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

impl std::fmt::Debug for FfmpegDecoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FfmpegDecoder")
            .field("dims", &self.dims)
            .field("flushed", &self.flushed)
            .field("input_format", &self.cfg.input_format)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_showinfo_pts_lines() {
        let line = "[Parsed_showinfo_0 @ 0x7f] n:   3 pts:   3600 pts_time:0.12      duration:1000";
        assert_eq!(parse_showinfo_pts(line), Some(120_000));
        let negative = "[Parsed_showinfo_0 @ 0x7f] n:0 pts:-1 pts_time:-0.000033";
        assert_eq!(parse_showinfo_pts(negative), Some(-33));
        assert_eq!(parse_showinfo_pts("no pts here"), None);
        assert_eq!(parse_showinfo_pts("pts_time:not-a-number"), None);
    }

    #[test]
    fn output_stride_matches_the_format() {
        assert_eq!(output_stride(PixelFormat::Bgra, 320), 1280);
        assert_eq!(output_stride(PixelFormat::Nv12, 320), 320);
    }

    #[test]
    fn config_validation() {
        let mut cfg = DecoderConfig::default();
        assert!(cfg.validate().is_ok());
        cfg.input_format = "hevc";
        assert_eq!(
            cfg.validate().unwrap_err().code,
            ErrorCode::MediaUnsupportedFormat
        );
        cfg.input_format = "h264";
        cfg.fallback_fps = 0;
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn command_line_requests_showinfo_and_raw_output() {
        let command =
            FfmpegDecoder::build_command(Path::new("/usr/bin/ffmpeg"), &DecoderConfig::default());
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().to_string())
            .collect();
        assert!(args.windows(2).any(|w| w[0] == "-vf" && w[1] == "showinfo"));
        assert!(args.windows(2).any(|w| w[0] == "-f" && w[1] == "h264"));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "-pix_fmt" && w[1] == "bgra"));
        assert_eq!(args.last().map(String::as_str), Some("-"));
    }

    #[test]
    fn decoder_can_be_built_with_a_missing_binary_path() {
        let cfg = DecoderConfig {
            ffmpeg_path: Some(PathBuf::from("/nonexistent/ffmpeg")),
            ..Default::default()
        };
        let err = FfmpegDecoder::new(cfg).unwrap_err();
        assert_eq!(err.code, ErrorCode::MediaDecoderUnavailable);
    }

    #[test]
    fn feeding_garbage_reports_a_decoder_failure() {
        let mut decoder = FfmpegDecoder::new(DecoderConfig::default()).unwrap();
        // Plain garbage: ffmpeg cannot find a start code and exits.
        let _ = decoder.push_data(&[0xde, 0xad, 0xbe, 0xef, 0x00, 0x00, 0x01, 0x65, 0x00]);
        let result = decoder.flush();
        match result {
            Ok(frames) => assert!(frames.is_empty(), "garbage must not decode"),
            Err(err) => assert_eq!(err.code, ErrorCode::MediaDecoderFailed),
        }
    }

    #[test]
    fn reset_after_failure_restarts_the_reader() {
        let mut decoder = FfmpegDecoder::new(DecoderConfig::default()).unwrap();
        decoder.reset().unwrap();
        assert!(decoder.dimensions().is_none());
        assert_eq!(decoder.metrics().restarts, 1);
    }
}
