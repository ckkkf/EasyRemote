//! H.264 video encoding through an ffmpeg child process.
//!
//! Frames are written to ffmpeg stdin as raw pixels and the encoded Annex-B
//! byte stream is read from stdout, split into NAL units and grouped into
//! access units. This keeps the encoder independent of any Rust bindings: the
//! exact same code path drives h264_videotoolbox (hardware) and libx264
//! (software), whichever the probe finds.
//!
//! ## Bitrate changes
//!
//! A running ffmpeg cannot change its target bitrate over a pipe: VideoToolbox
//! reads its configuration once when the session is created and libx264 has no
//! runtime rate-control command channel. [FfmpegEncoder::set_bitrate] therefore
//! **restarts the encoder child** with the new -b:v value. Frames still in
//! flight are flushed first and returned to the caller, so a rate change does
//! not silently drop pictures; the decoder sees a fresh IDR afterwards.
//!
//! ## Backpressure
//!
//! If the encoder stops draining its input (slow hardware, stalled consumer),
//! queued timestamps grow. [FfmpegEncoder] stops accepting frames once more
//! than [MAX_PENDING_FRAMES] are in flight and reports ER-5005 instead of
//! buffering unbounded memory.

use crate::annexb::{AccessUnit, AccessUnitAssembler, AnnexBScanner, ParameterSets};
use crate::backends::ProbeReport;
use crate::error::Stage;
use crate::frame::{EncodedFrame, PixelFormat, VideoFrame};
use crate::metrics::{EncoderMetrics, EncoderMetricsSnapshot};
use crate::process::ChildProcess;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Upper bound on frames written but not yet confirmed by the encoder.
pub const MAX_PENDING_FRAMES: usize = 90;

/// 编码器子进程句柄：子进程、输入管道、NAL 输出通道、读取线程。
type EncoderChild = (ChildProcess, ChildStdin, Receiver<Vec<u8>>, JoinHandle<()>);

/// Flush budget before a hung encoder is reported as failed.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(10);

/// H.264 encoder selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideoCodec {
    /// macOS VideoToolbox hardware encoder.
    H264VideoToolbox,
    /// Software encoder from x264.
    H264Libx264,
    /// Any other ffmpeg encoder name; validated against the probe at start-up.
    Other(String),
}

impl VideoCodec {
    pub fn ffmpeg_name(&self) -> &str {
        match self {
            VideoCodec::H264VideoToolbox => "h264_videotoolbox",
            VideoCodec::H264Libx264 => "libx264",
            VideoCodec::Other(name) => name.as_str(),
        }
    }

    pub fn from_name(name: &str) -> Self {
        match name {
            "h264_videotoolbox" => VideoCodec::H264VideoToolbox,
            "libx264" => VideoCodec::H264Libx264,
            other => VideoCodec::Other(other.to_string()),
        }
    }

    /// Best encoder according to the local probe. Falls back to libx264 when
    /// the probe found nothing, so the caller still gets a clear error from
    /// [EncoderConfig::validate] instead of a silent fallback.
    pub fn preferred() -> Self {
        match ProbeReport::cached().preferred_h264_encoder() {
            Some(name) => Self::from_name(name),
            None => VideoCodec::H264Libx264,
        }
    }

    pub fn is_hardware(&self) -> bool {
        ProbeReport::is_hardware_encoder(self.ffmpeg_name())
    }
}

/// Encoder parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncoderConfig {
    pub width: u32,
    pub height: u32,
    /// Pixel layout of the frames handed to [Encoder::push_frame].
    pub input_format: PixelFormat,
    pub fps: u32,
    pub bitrate_kbps: u32,
    /// Keyframe interval in frames.
    pub gop: u32,
    pub codec: VideoCodec,
    /// x264 preset; ignored by hardware encoders.
    pub preset: Option<String>,
    /// x264 tune string; ignored by hardware encoders.
    pub tune: Option<String>,
    pub extra_args: Vec<String>,
    /// Override binary discovery (tests, bundled ffmpeg).
    pub ffmpeg_path: Option<PathBuf>,
}

impl Default for EncoderConfig {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 720,
            input_format: PixelFormat::Bgra,
            fps: 30,
            bitrate_kbps: 2_500,
            gop: 60,
            codec: VideoCodec::preferred(),
            preset: Some("veryfast".to_string()),
            tune: Some("zerolatency".to_string()),
            extra_args: Vec::new(),
            ffmpeg_path: None,
        }
    }
}

impl EncoderConfig {
    pub fn new(width: u32, height: u32, fps: u32, bitrate_kbps: u32) -> Self {
        Self {
            width,
            height,
            fps,
            bitrate_kbps,
            ..Self::default()
        }
    }

    /// Reject impossible parameters and missing codecs before spawning.
    pub fn validate(&self) -> Result<()> {
        if self.width == 0 || self.height == 0 || self.width > 7680 || self.height > 4320 {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaProfileUnsupported,
                format!(
                    "encoder size {}x{} is out of range",
                    self.width, self.height
                ),
            ));
        }
        // The pipeline always converts to yuv420p, which needs even dimensions.
        if !self.width.is_multiple_of(2) || !self.height.is_multiple_of(2) {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaProfileUnsupported,
                format!(
                    "H.264 4:2:0 encoding needs even dimensions, got {}x{}",
                    self.width, self.height
                ),
            ));
        }
        if !(1..=120).contains(&self.fps) {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaProfileUnsupported,
                format!("encoder fps {} outside 1..=120", self.fps),
            ));
        }
        if !(32..=100_000).contains(&self.bitrate_kbps) {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaProfileUnsupported,
                format!("bitrate {} kbit/s outside 32..=100000", self.bitrate_kbps),
            ));
        }
        if self.gop == 0 {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaProfileUnsupported,
                "GOP length must be positive",
            ));
        }
        if !ProbeReport::cached().has_encoder(self.codec.ffmpeg_name()) {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaEncoderUnavailable,
                format!(
                    "ffmpeg does not provide the encoder {}",
                    self.codec.ffmpeg_name()
                ),
            )
            .with_detail("run ffmpeg -encoders to list the available codecs"));
        }
        Ok(())
    }

    fn frame_duration_us(&self) -> u64 {
        1_000_000 / self.fps.max(1) as u64
    }
}

/// Video encoder interface.
pub trait Encoder: Send {
    /// Feed one raw frame; returns every access unit completed by this call.
    fn push_frame(&mut self, frame: &VideoFrame) -> Result<Vec<EncodedFrame>>;
    /// Close the input pipe and return the remaining access units.
    fn flush(&mut self) -> Result<Vec<EncodedFrame>>;
    /// Change the target bitrate. Returns the frames flushed from the previous
    /// encoder instance (the implementation restarts ffmpeg).
    fn set_bitrate(&mut self, bitrate_kbps: u32) -> Result<Vec<EncodedFrame>>;
    /// Force the next encoded picture to be an IDR that carries SPS/PPS.
    ///
    /// Called when a controller joins or its decoder was reset and asks for a
    /// keyframe. Encoders that cannot be asked return no frames; the caller then
    /// waits for the natural GOP boundary.
    fn force_keyframe(&mut self) -> Result<Vec<EncodedFrame>> {
        Ok(Vec::new())
    }
    fn config(&self) -> &EncoderConfig;
    fn metrics(&self) -> EncoderMetricsSnapshot;
}

#[derive(Debug)]
struct SubmittedFrame {
    pts_us: u64,
    submitted_at: Instant,
}

/// H.264 encoder backed by an ffmpeg process.
pub struct FfmpegEncoder {
    cfg: EncoderConfig,
    ffmpeg: PathBuf,
    process: ChildProcess,
    stdin: Option<ChildStdin>,
    rx: Receiver<Vec<u8>>,
    reader: Option<JoinHandle<()>>,
    assembler: AccessUnitAssembler,
    /// Most recent SPS/PPS, repeated in front of every IDR.
    params: ParameterSets,
    pending: VecDeque<SubmittedFrame>,
    ready: VecDeque<EncodedFrame>,
    metrics: EncoderMetrics,
    last_pts_us: u64,
    flushed: bool,
}

impl FfmpegEncoder {
    /// Start an encoder for the given configuration.
    pub fn new(cfg: EncoderConfig) -> Result<Self> {
        cfg.validate()?;
        let ffmpeg = cfg
            .ffmpeg_path
            .clone()
            .or_else(|| ProbeReport::cached().ffmpeg_path().map(Path::to_path_buf))
            .ok_or_else(|| {
                EasyRemoteError::new(
                    ErrorCode::MediaEncoderUnavailable,
                    "ffmpeg is required for encoding but was not found",
                )
            })?;
        let (process, stdin, rx, reader) = Self::start(&ffmpeg, &cfg)?;
        Ok(Self {
            metrics: EncoderMetrics::new(),
            cfg,
            ffmpeg,
            process,
            stdin: Some(stdin),
            rx,
            reader: Some(reader),
            assembler: AccessUnitAssembler::new(),
            params: ParameterSets::new(),
            pending: VecDeque::new(),
            ready: VecDeque::new(),
            last_pts_us: 0,
            flushed: false,
        })
    }

    fn start(ffmpeg: &Path, cfg: &EncoderConfig) -> Result<EncoderChild> {
        let command = Self::build_command(ffmpeg, cfg);
        let mut process = ChildProcess::spawn(command, Stage::VideoEncoder, None)?;
        process.ensure_running(Duration::from_millis(250))?;
        let stdin = process.take_stdin().ok_or_else(|| {
            EasyRemoteError::new(
                ErrorCode::MediaEncoderUnavailable,
                "ffmpeg did not expose a stdin pipe",
            )
        })?;
        let stdout = process.take_stdout().ok_or_else(|| {
            EasyRemoteError::new(
                ErrorCode::MediaEncoderUnavailable,
                "ffmpeg did not expose a stdout pipe",
            )
        })?;
        let (tx, rx) = mpsc::channel();
        let reader = std::thread::Builder::new()
            .name("er-encoder-reader".to_string())
            .spawn(move || read_nals(stdout, tx))
            .map_err(|err| {
                EasyRemoteError::new(
                    ErrorCode::MediaEncoderUnavailable,
                    format!("cannot start encoder reader: {err}"),
                )
            })?;
        Ok((process, stdin, rx, reader))
    }

    fn build_command(ffmpeg: &Path, cfg: &EncoderConfig) -> Command {
        let mut command = Command::new(ffmpeg);
        command
            .arg("-hide_banner")
            .arg("-loglevel")
            .arg("warning")
            .arg("-nostdin")
            .arg("-f")
            .arg("rawvideo")
            .arg("-pix_fmt")
            .arg(cfg.input_format.rawvideo_name())
            .arg("-s")
            .arg(format!("{}x{}", cfg.width, cfg.height))
            .arg("-r")
            .arg(cfg.fps.to_string())
            .arg("-i")
            .arg("-")
            .arg("-an")
            .arg("-c:v")
            .arg(cfg.codec.ffmpeg_name())
            .arg("-b:v")
            .arg(format!("{}k", cfg.bitrate_kbps))
            .arg("-g")
            .arg(cfg.gop.to_string())
            .arg("-keyint_min")
            .arg(cfg.gop.to_string())
            .arg("-sc_threshold")
            .arg("0")
            .arg("-pix_fmt")
            .arg("yuv420p");
        match &cfg.codec {
            VideoCodec::H264Libx264 => {
                if let Some(preset) = &cfg.preset {
                    command.arg("-preset").arg(preset);
                }
                if let Some(tune) = &cfg.tune {
                    command.arg("-tune").arg(tune);
                }
                // Repeat SPS/PPS before every IDR so a decoder can join the
                // stream at any keyframe (and recover after a restart).
                command
                    .arg("-x264-params")
                    .arg("repeat-headers=1:bframes=0");
            }
            VideoCodec::H264VideoToolbox => {
                command.arg("-realtime").arg("1");
            }
            VideoCodec::Other(_) => {}
        }
        for arg in &cfg.extra_args {
            command.arg(arg);
        }
        command.arg("-f").arg("h264").arg("-");
        command
    }

    fn finish_access_unit(&mut self, mut unit: AccessUnit) -> EncodedFrame {
        // Make every keyframe self-contained: a receiver that joins at this IDR
        // must be able to start decoding, and a hardware encoder may have sent
        // SPS/PPS only once (or in a unit of their own).
        if unit.keyframe && self.params.ensure_present(&mut unit) {
            tracing::debug!(
                nal_types = ?unit.nal_types,
                "repeated SPS/PPS in front of an IDR"
            );
        }
        let submitted = self.pending.pop_front();
        let pts_us = submitted
            .as_ref()
            .map(|frame| frame.pts_us)
            .unwrap_or(self.last_pts_us);
        let encode_us = submitted
            .map(|frame| frame.submitted_at.elapsed().as_micros() as u64)
            .unwrap_or(0);
        self.last_pts_us = pts_us.saturating_add(self.cfg.frame_duration_us());
        self.metrics
            .record_output(unit.data.len() as u64, unit.keyframe, encode_us);
        EncodedFrame {
            data: unit.data,
            keyframe: unit.keyframe,
            pts_us,
        }
    }

    /// Move every NAL the reader thread has produced into the assembler.
    fn collect_ready(&mut self) -> Vec<EncodedFrame> {
        let mut frames = Vec::new();
        loop {
            match self.rx.try_recv() {
                Ok(nal) => {
                    // Observe at NAL level, not per access unit: the assembler
                    // drops a parameter-set-only unit (no picture), and some
                    // encoders - VideoToolbox, for one - emit SPS/PPS that way.
                    // Learning them here is what makes every IDR self-contained.
                    self.params.observe(&nal);
                    if let Some(unit) = self.assembler.push(&nal) {
                        frames.push(self.finish_access_unit(unit));
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        frames
    }

    /// Block until at least one NAL arrives, used for backpressure.
    fn wait_for_output(&mut self) -> Result<()> {
        match self.rx.recv_timeout(Duration::from_millis(200)) {
            Ok(nal) => {
                self.params.observe(&nal);
                if let Some(unit) = self.assembler.push(&nal) {
                    let frame = self.finish_access_unit(unit);
                    self.ready.push_back(frame);
                }
                Ok(())
            }
            Err(RecvTimeoutError::Timeout) => Ok(()),
            Err(RecvTimeoutError::Disconnected) => {
                Err(self.process.pipe_error("stopped producing encoded frames"))
            }
        }
    }
}

fn read_nals(mut stdout: ChildStdout, tx: mpsc::Sender<Vec<u8>>) {
    let mut scanner = AnnexBScanner::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        match stdout.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                for nal in scanner.push(&buffer[..count]) {
                    if tx.send(nal).is_err() {
                        return;
                    }
                }
            }
            Err(_) => break,
        }
    }
    for nal in scanner.finish() {
        if tx.send(nal).is_err() {
            return;
        }
    }
}

impl Encoder for FfmpegEncoder {
    fn push_frame(&mut self, frame: &VideoFrame) -> Result<Vec<EncodedFrame>> {
        if self.flushed {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaEncoderFailed,
                "encoder was already flushed",
            ));
        }
        if frame.width != self.cfg.width
            || frame.height != self.cfg.height
            || frame.format != self.cfg.input_format
        {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaUnsupportedFormat,
                format!(
                    "frame {}x{} {} does not match encoder {}x{} {}",
                    frame.width,
                    frame.height,
                    frame.format,
                    self.cfg.width,
                    self.cfg.height,
                    self.cfg.input_format
                ),
            ));
        }
        // Backpressure: never let the timestamp queue grow without bound.
        let deadline = Instant::now() + Duration::from_secs(3);
        while self.pending.len() >= MAX_PENDING_FRAMES {
            if Instant::now() >= deadline {
                self.metrics.record_dropped(1);
                return Err(EasyRemoteError::new(
                    ErrorCode::MediaEncoderFailed,
                    "encoder is not draining its input",
                )
                .with_detail(self.process.stderr_text()));
            }
            self.wait_for_output()?;
        }
        let write_result = match self.stdin.as_mut() {
            Some(stdin) => stdin.write_all(&frame.data),
            None => {
                return Err(EasyRemoteError::new(
                    ErrorCode::MediaEncoderFailed,
                    "encoder input pipe is closed",
                ))
            }
        };
        if let Err(err) = write_result {
            return Err(self
                .process
                .pipe_error(&format!("rejected a frame ({})", err.kind())));
        }
        self.metrics.record_input(frame.data.len() as u64);
        self.pending.push_back(SubmittedFrame {
            pts_us: frame.timestamp_us,
            submitted_at: Instant::now(),
        });
        let mut frames: Vec<EncodedFrame> = self.ready.drain(..).collect();
        frames.extend(self.collect_ready());
        Ok(frames)
    }

    fn flush(&mut self) -> Result<Vec<EncodedFrame>> {
        if self.flushed {
            return Ok(Vec::new());
        }
        self.flushed = true;
        // Closing the pipe makes ffmpeg finish its encoder delay and exit.
        self.stdin = None;
        let deadline = Instant::now() + FLUSH_TIMEOUT;
        let mut frames: Vec<EncodedFrame> = self.ready.drain(..).collect();
        loop {
            match self.rx.recv_timeout(Duration::from_millis(200)) {
                Ok(nal) => {
                    self.params.observe(&nal);
                    if let Some(unit) = self.assembler.push(&nal) {
                        frames.push(self.finish_access_unit(unit));
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    if Instant::now() >= deadline {
                        self.process.kill();
                        return Err(EasyRemoteError::new(
                            ErrorCode::MediaEncoderFailed,
                            "encoder did not finish flushing",
                        )
                        .with_detail(self.process.stderr_text()));
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        if let Some(unit) = self.assembler.finish() {
            frames.push(self.finish_access_unit(unit));
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        let status = self.process.wait().map_err(|err| {
            EasyRemoteError::new(
                ErrorCode::MediaEncoderFailed,
                format!("encoder wait failed: {err}"),
            )
        })?;
        if !status.success() {
            let detail = self.process.stderr_text();
            if frames.is_empty() {
                return Err(crate::error::stage_error(
                    Stage::VideoEncoder,
                    "encoder failed without producing frames",
                    &detail,
                ));
            }
            tracing::warn!(
                code = ?status.code(),
                detail = %detail,
                "encoder exited non-zero after producing frames"
            );
        }
        Ok(frames)
    }

    fn set_bitrate(&mut self, bitrate_kbps: u32) -> Result<Vec<EncodedFrame>> {
        if self.cfg.bitrate_kbps == bitrate_kbps {
            return Ok(Vec::new());
        }
        let tail = self.flush()?;
        self.cfg.bitrate_kbps = bitrate_kbps;
        let (process, stdin, rx, reader) = Self::start(&self.ffmpeg, &self.cfg)?;
        self.process = process;
        self.stdin = Some(stdin);
        self.rx = rx;
        self.reader = Some(reader);
        self.assembler.reset();
        self.params.clear();
        self.pending.clear();
        self.flushed = false;
        self.metrics.record_restart();
        tracing::info!(bitrate_kbps, "encoder restarted with a new bitrate");
        Ok(tail)
    }

    /// Restart the child so the next stream begins with a self-contained IDR.
    ///
    /// ffmpeg has no runtime control channel over a pipe: neither x264 nor
    /// VideoToolbox can be asked for an IDR mid-stream from the writing side.
    /// A fresh session is the only way to guarantee one. The partial access
    /// unit in flight is discarded on purpose - the receiver keeps showing the
    /// last decoded picture until the new IDR arrives, which is exactly what a
    /// keyframe request is for.
    fn force_keyframe(&mut self) -> Result<Vec<EncodedFrame>> {
        if self.flushed {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaEncoderFailed,
                "encoder was already flushed",
            ));
        }
        self.stdin = None;
        self.process.kill();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        let (process, stdin, rx, reader) = Self::start(&self.ffmpeg, &self.cfg)?;
        self.process = process;
        self.stdin = Some(stdin);
        self.rx = rx;
        self.reader = Some(reader);
        self.assembler.reset();
        self.params.clear();
        self.pending.clear();
        self.ready.clear();
        self.metrics.record_restart();
        tracing::info!("encoder restarted to force an IDR for a keyframe request");
        Ok(Vec::new())
    }

    fn config(&self) -> &EncoderConfig {
        &self.cfg
    }

    fn metrics(&self) -> EncoderMetricsSnapshot {
        self.metrics.snapshot()
    }
}

impl Drop for FfmpegEncoder {
    fn drop(&mut self) {
        self.stdin = None;
        self.process.kill();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

impl std::fmt::Debug for FfmpegEncoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FfmpegEncoder")
            .field("codec", &self.cfg.codec)
            .field(
                "size",
                &format_args!("{}x{}@{}", self.cfg.width, self.cfg.height, self.cfg.fps),
            )
            .field("bitrate_kbps", &self.cfg.bitrate_kbps)
            .field("pending", &self.pending.len())
            .finish()
    }
}
