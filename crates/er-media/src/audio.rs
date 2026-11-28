//! Audio encoding and decoding through ffmpeg child processes.
//!
//! The audio path mirrors the video path: raw PCM in, compressed bytes out,
//! and the inverse on the far side. Only the minimum needed by a remote
//! desktop session is implemented:
//!
//! * 48 kHz stereo signed 16-bit little-endian PCM on the application side;
//! * AAC in ADTS framing (default) or Opus in Ogg framing;
//! * ADTS is parsed into individual access units so each one can be sent as a
//!   datagram; Ogg pages are forwarded as they arrive (the container already
//!   carries framing, so no extra splitting is required).
//!
//! Timestamps: AAC emits 1024 samples per access unit, so the encoder keeps a
//! queue of submitted input timestamps and pops one per output unit, falling
//! back to the nominal 1024-sample duration. The decoder derives timestamps
//! from the number of decoded samples, which is exact for a constant-rate
//! stream.

use crate::error::Stage;
use crate::frame::{AudioFrame, EncodedAudioFrame};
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

const FLUSH_TIMEOUT: Duration = Duration::from_secs(10);

/// Supported audio codecs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCodec {
    /// AAC with ADTS framing (native ffmpeg encoder).
    Aac,
    /// Opus in Ogg framing (libopus).
    Opus,
}

impl AudioCodec {
    pub const fn encoder_name(self) -> &'static str {
        match self {
            AudioCodec::Aac => "aac",
            AudioCodec::Opus => "libopus",
        }
    }

    pub const fn muxer(self) -> &'static str {
        match self {
            AudioCodec::Aac => "adts",
            AudioCodec::Opus => "ogg",
        }
    }

    /// ffmpeg input format used when decoding this codec.
    pub const fn input_format(self) -> &'static str {
        match self {
            AudioCodec::Aac => "aac",
            AudioCodec::Opus => "ogg",
        }
    }

    /// Whether the local ffmpeg exposes the encoder for this codec.
    pub fn is_available(self) -> bool {
        crate::backends::ProbeReport::cached().has_encoder(self.encoder_name())
    }
}

/// Encoder/decoder parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioConfig {
    pub sample_rate: u32,
    pub channels: u16,
    pub codec: AudioCodec,
    pub bitrate_kbps: u32,
    pub ffmpeg_path: Option<PathBuf>,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            channels: 2,
            codec: AudioCodec::Aac,
            bitrate_kbps: 128,
            ffmpeg_path: None,
        }
    }
}

impl AudioConfig {
    pub fn new(sample_rate: u32, channels: u16, codec: AudioCodec) -> Self {
        Self {
            sample_rate,
            channels,
            codec,
            ..Self::default()
        }
    }

    pub fn validate(&self) -> Result<()> {
        if !(8_000..=96_000).contains(&self.sample_rate) {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaProfileUnsupported,
                format!("sample rate {} outside 8000..=96000", self.sample_rate),
            ));
        }
        if !(1..=2).contains(&self.channels) {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaProfileUnsupported,
                format!("channel count {} outside 1..=2", self.channels),
            ));
        }
        if !(16..=512).contains(&self.bitrate_kbps) {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaProfileUnsupported,
                format!(
                    "audio bitrate {} kbit/s outside 16..=512",
                    self.bitrate_kbps
                ),
            ));
        }
        if !AudioCodec::is_available(self.codec) {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaEncoderUnavailable,
                format!("ffmpeg does not provide {}", self.codec.encoder_name()),
            ));
        }
        Ok(())
    }

    /// PCM frame duration for one AAC access unit (1024 samples).
    fn access_unit_us(&self) -> u64 {
        1024 * 1_000_000 / self.sample_rate.max(1) as u64
    }
}

/// Split an ADTS byte stream into complete frames.
#[derive(Debug, Default)]
pub struct AdtsFramer {
    buffer: Vec<u8>,
}

impl AdtsFramer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed bytes; returns every complete ADTS frame in order.
    pub fn push(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        self.buffer.extend_from_slice(data);
        let mut out = Vec::new();
        loop {
            let Some(length) = adts_frame_len(&self.buffer) else {
                // Either incomplete or resynchronising; drop leading bytes that
                // cannot start a frame so the buffer stays bounded.
                if self.buffer.len() > 2 && !self.buffer.starts_with(&[0xff]) {
                    self.buffer.remove(0);
                    continue;
                }
                break;
            };
            if self.buffer.len() < length {
                break;
            }
            out.push(self.buffer.drain(..length).collect());
        }
        out
    }

    pub fn finish(&mut self) -> Vec<Vec<u8>> {
        let rest = std::mem::take(&mut self.buffer);
        if rest.is_empty() {
            Vec::new()
        } else {
            vec![rest]
        }
    }
}

/// ADTS frame length from a header; None when the header is incomplete or bad.
pub fn adts_frame_len(buffer: &[u8]) -> Option<usize> {
    if buffer.len() < 7 {
        return None;
    }
    if buffer[0] != 0xff || buffer[1] & 0xf0 != 0xf0 {
        return None;
    }
    let protection_absent = buffer[1] & 0x01;
    let header_len = if protection_absent == 1 { 7 } else { 9 };
    let length = (((buffer[3] & 0x03) as usize) << 11)
        | ((buffer[4] as usize) << 3)
        | ((buffer[5] as usize) >> 5);
    if length < header_len {
        return None;
    }
    Some(length)
}

/// Audio encoder interface.
pub trait AudioEncoder: Send {
    fn push_frame(&mut self, frame: &AudioFrame) -> Result<Vec<EncodedAudioFrame>>;
    fn flush(&mut self) -> Result<Vec<EncodedAudioFrame>>;
    fn config(&self) -> &AudioConfig;
    fn metrics(&self) -> EncoderMetricsSnapshot;
}

/// Audio decoder interface.
pub trait AudioDecoder: Send {
    fn push_data(&mut self, data: &[u8]) -> Result<Vec<AudioFrame>>;
    fn next_frame(&mut self, timeout: Duration) -> Result<Option<AudioFrame>>;
    fn flush(&mut self) -> Result<Vec<AudioFrame>>;
    fn metrics(&self) -> EncoderMetricsSnapshot;
}

fn resolve_ffmpeg(explicit: &Option<PathBuf>, stage: Stage) -> Result<PathBuf> {
    explicit
        .clone()
        .or_else(|| {
            crate::backends::ProbeReport::cached()
                .ffmpeg_path()
                .map(Path::to_path_buf)
        })
        .ok_or_else(|| {
            EasyRemoteError::new(
                stage.unavailable_code(),
                "ffmpeg is required for audio but was not found",
            )
        })
}

/// AAC / Opus encoder backed by an ffmpeg process.
pub struct FfmpegAudioEncoder {
    cfg: AudioConfig,
    process: ChildProcess,
    stdin: Option<ChildStdin>,
    rx: Receiver<Vec<u8>>,
    reader: Option<JoinHandle<()>>,
    pending: VecDeque<u64>,
    metrics: EncoderMetrics,
    last_pts_us: u64,
    flushed: bool,
}

impl FfmpegAudioEncoder {
    pub fn new(cfg: AudioConfig) -> Result<Self> {
        cfg.validate()?;
        let ffmpeg = resolve_ffmpeg(&cfg.ffmpeg_path, Stage::AudioEncoder)?;
        let command = Self::build_command(&ffmpeg, &cfg);
        let mut process = ChildProcess::spawn(command, Stage::AudioEncoder, None)?;
        process.ensure_running(Duration::from_millis(250))?;
        let stdin = process.take_stdin().ok_or_else(|| {
            EasyRemoteError::new(
                ErrorCode::MediaEncoderUnavailable,
                "ffmpeg has no stdin pipe",
            )
        })?;
        let stdout = process.take_stdout().ok_or_else(|| {
            EasyRemoteError::new(
                ErrorCode::MediaEncoderUnavailable,
                "ffmpeg has no stdout pipe",
            )
        })?;
        let codec = cfg.codec;
        let (tx, rx) = mpsc::channel();
        let reader = std::thread::Builder::new()
            .name("er-audio-encoder-reader".to_string())
            .spawn(move || read_audio_units(stdout, codec, tx))
            .map_err(|err| {
                EasyRemoteError::new(
                    ErrorCode::MediaEncoderUnavailable,
                    format!("cannot start audio reader: {err}"),
                )
            })?;
        Ok(Self {
            metrics: EncoderMetrics::new(),
            cfg,
            process,
            stdin: Some(stdin),
            rx,
            reader: Some(reader),
            pending: VecDeque::new(),
            last_pts_us: 0,
            flushed: false,
        })
    }

    fn build_command(ffmpeg: &Path, cfg: &AudioConfig) -> Command {
        let mut command = Command::new(ffmpeg);
        command
            .arg("-hide_banner")
            .arg("-loglevel")
            .arg("warning")
            .arg("-nostdin")
            .arg("-f")
            .arg("s16le")
            .arg("-ar")
            .arg(cfg.sample_rate.to_string())
            .arg("-ac")
            .arg(cfg.channels.to_string())
            .arg("-i")
            .arg("-")
            .arg("-c:a")
            .arg(cfg.codec.encoder_name())
            .arg("-b:a")
            .arg(format!("{}k", cfg.bitrate_kbps))
            .arg("-f")
            .arg(cfg.codec.muxer())
            .arg("-");
        command
    }

    fn collect_ready(&mut self) -> Vec<EncodedAudioFrame> {
        let mut out = Vec::new();
        loop {
            match self.rx.try_recv() {
                Ok(unit) => {
                    let pts_us = self.pending.pop_front().unwrap_or(self.last_pts_us);
                    self.last_pts_us = pts_us.saturating_add(self.cfg.access_unit_us());
                    self.metrics.record_output(unit.len() as u64, false, 0);
                    out.push(EncodedAudioFrame { data: unit, pts_us });
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        out
    }
}

fn read_audio_units(mut stdout: ChildStdout, codec: AudioCodec, tx: mpsc::Sender<Vec<u8>>) {
    let mut buffer = [0u8; 16 * 1024];
    if codec == AudioCodec::Aac {
        let mut framer = AdtsFramer::new();
        loop {
            match stdout.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => {
                    for unit in framer.push(&buffer[..count]) {
                        if tx.send(unit).is_err() {
                            return;
                        }
                    }
                }
                Err(_) => break,
            }
        }
        for unit in framer.finish() {
            let _ = tx.send(unit);
        }
        return;
    }
    loop {
        match stdout.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                if tx.send(buffer[..count].to_vec()).is_err() {
                    return;
                }
            }
            Err(_) => break,
        }
    }
}

impl AudioEncoder for FfmpegAudioEncoder {
    fn push_frame(&mut self, frame: &AudioFrame) -> Result<Vec<EncodedAudioFrame>> {
        if self.flushed {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaEncoderFailed,
                "audio encoder was already flushed",
            ));
        }
        if frame.sample_rate != self.cfg.sample_rate || frame.channels != self.cfg.channels {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaUnsupportedFormat,
                format!(
                    "audio frame {} Hz / {} ch does not match encoder {} Hz / {} ch",
                    frame.sample_rate, frame.channels, self.cfg.sample_rate, self.cfg.channels
                ),
            ));
        }
        let write_result = match self.stdin.as_mut() {
            Some(stdin) => stdin.write_all(&frame.data),
            None => {
                return Err(EasyRemoteError::new(
                    ErrorCode::MediaEncoderFailed,
                    "audio encoder input pipe is closed",
                ))
            }
        };
        if write_result.is_err() {
            return Err(self.process.pipe_error("rejected audio samples"));
        }
        self.metrics.record_input(frame.data.len() as u64);
        self.pending.push_back(frame.timestamp_us);
        Ok(self.collect_ready())
    }

    fn flush(&mut self) -> Result<Vec<EncodedAudioFrame>> {
        if self.flushed {
            return Ok(Vec::new());
        }
        self.flushed = true;
        self.stdin = None;
        let deadline = Instant::now() + FLUSH_TIMEOUT;
        let mut frames = Vec::new();
        loop {
            match self.rx.recv_timeout(Duration::from_millis(200)) {
                Ok(unit) => {
                    let pts_us = self.pending.pop_front().unwrap_or(self.last_pts_us);
                    self.last_pts_us = pts_us.saturating_add(self.cfg.access_unit_us());
                    self.metrics.record_output(unit.len() as u64, false, 0);
                    frames.push(EncodedAudioFrame { data: unit, pts_us });
                }
                Err(RecvTimeoutError::Timeout) => {
                    if Instant::now() >= deadline {
                        self.process.kill();
                        return Err(EasyRemoteError::new(
                            ErrorCode::MediaEncoderFailed,
                            "audio encoder did not finish flushing",
                        ));
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        let status = self.process.wait().map_err(|err| {
            EasyRemoteError::new(
                ErrorCode::MediaEncoderFailed,
                format!("audio encoder wait failed: {err}"),
            )
        })?;
        if !status.success() && frames.is_empty() {
            return Err(crate::error::stage_error(
                Stage::AudioEncoder,
                "audio encoder failed without producing frames",
                &self.process.stderr_text(),
            ));
        }
        Ok(frames)
    }

    fn config(&self) -> &AudioConfig {
        &self.cfg
    }

    fn metrics(&self) -> EncoderMetricsSnapshot {
        self.metrics.snapshot()
    }
}

impl std::fmt::Debug for FfmpegAudioEncoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FfmpegAudioEncoder")
            .field("codec", &self.cfg.codec)
            .field("sample_rate", &self.cfg.sample_rate)
            .field("channels", &self.cfg.channels)
            .finish()
    }
}

impl Drop for FfmpegAudioEncoder {
    fn drop(&mut self) {
        self.stdin = None;
        self.process.kill();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

/// AAC / Opus decoder backed by an ffmpeg process.
pub struct FfmpegAudioDecoder {
    cfg: AudioConfig,
    process: ChildProcess,
    stdin: Option<ChildStdin>,
    rx: Receiver<Vec<u8>>,
    reader: Option<JoinHandle<()>>,
    remainder: Vec<u8>,
    total_samples: u64,
    metrics: EncoderMetrics,
    flushed: bool,
}

impl FfmpegAudioDecoder {
    pub fn new(cfg: AudioConfig) -> Result<Self> {
        cfg.validate()?;
        let ffmpeg = resolve_ffmpeg(&cfg.ffmpeg_path, Stage::AudioDecoder)?;
        let command = Self::build_command(&ffmpeg, &cfg);
        let mut process = ChildProcess::spawn(command, Stage::AudioDecoder, None)?;
        process.ensure_running(Duration::from_millis(250))?;
        let stdin = process.take_stdin().ok_or_else(|| {
            EasyRemoteError::new(
                ErrorCode::MediaDecoderUnavailable,
                "ffmpeg has no stdin pipe",
            )
        })?;
        let stdout = process.take_stdout().ok_or_else(|| {
            EasyRemoteError::new(
                ErrorCode::MediaDecoderUnavailable,
                "ffmpeg has no stdout pipe",
            )
        })?;
        let (tx, rx) = mpsc::channel();
        let reader = std::thread::Builder::new()
            .name("er-audio-decoder-reader".to_string())
            .spawn(move || read_pcm(stdout, tx))
            .map_err(|err| {
                EasyRemoteError::new(
                    ErrorCode::MediaDecoderUnavailable,
                    format!("cannot start audio decoder reader: {err}"),
                )
            })?;
        Ok(Self {
            metrics: EncoderMetrics::new(),
            cfg,
            process,
            stdin: Some(stdin),
            rx,
            reader: Some(reader),
            remainder: Vec::new(),
            total_samples: 0,
            flushed: false,
        })
    }

    fn build_command(ffmpeg: &Path, cfg: &AudioConfig) -> Command {
        let mut command = Command::new(ffmpeg);
        command
            .arg("-hide_banner")
            .arg("-loglevel")
            .arg("warning")
            .arg("-nostdin")
            .arg("-f")
            .arg(cfg.codec.input_format())
            .arg("-i")
            .arg("-")
            .arg("-f")
            .arg("s16le")
            .arg("-ac")
            .arg(cfg.channels.to_string())
            .arg("-ar")
            .arg(cfg.sample_rate.to_string())
            .arg("-");
        command
    }

    fn drain(&mut self) -> Vec<AudioFrame> {
        let mut frames = Vec::new();
        loop {
            match self.rx.try_recv() {
                Ok(chunk) => {
                    if let Some(frame) = self.make_frame(chunk) {
                        frames.push(frame);
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        frames
    }

    fn make_frame(&mut self, chunk: Vec<u8>) -> Option<AudioFrame> {
        self.remainder.extend_from_slice(&chunk);
        let frame_bytes = self.cfg.channels as usize * 2;
        let usable = self.remainder.len() - self.remainder.len() % frame_bytes;
        if usable == 0 {
            return None;
        }
        let data: Vec<u8> = self.remainder.drain(..usable).collect();
        let samples = (usable / frame_bytes) as u64;
        let pts_us = self.total_samples * 1_000_000 / self.cfg.sample_rate as u64;
        self.total_samples += samples;
        let frame = AudioFrame::new(self.cfg.sample_rate, self.cfg.channels, data, pts_us);
        match frame {
            Ok(frame) => {
                self.metrics
                    .record_output(frame.data.len() as u64, false, 0);
                Some(frame)
            }
            Err(err) => {
                tracing::warn!(%err, "dropping an unaligned audio frame");
                None
            }
        }
    }
}

fn read_pcm(mut stdout: ChildStdout, tx: mpsc::Sender<Vec<u8>>) {
    let mut buffer = [0u8; 8192];
    loop {
        match stdout.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                if tx.send(buffer[..count].to_vec()).is_err() {
                    return;
                }
            }
            Err(_) => break,
        }
    }
}

impl AudioDecoder for FfmpegAudioDecoder {
    fn push_data(&mut self, data: &[u8]) -> Result<Vec<AudioFrame>> {
        if self.flushed {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaDecoderFailed,
                "audio decoder was already flushed",
            ));
        }
        if data.is_empty() {
            return Ok(Vec::new());
        }
        let write_result = match self.stdin.as_mut() {
            Some(stdin) => stdin.write_all(data),
            None => {
                return Err(EasyRemoteError::new(
                    ErrorCode::MediaDecoderFailed,
                    "audio decoder input pipe is closed",
                ))
            }
        };
        if write_result.is_err() {
            return Err(self.process.pipe_error("rejected encoded audio"));
        }
        self.metrics.record_input(data.len() as u64);
        Ok(self.drain())
    }

    fn next_frame(&mut self, timeout: Duration) -> Result<Option<AudioFrame>> {
        match self.rx.recv_timeout(timeout) {
            Ok(chunk) => Ok(self.make_frame(chunk)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                Err(self.process.pipe_error("stopped producing audio"))
            }
        }
    }

    fn flush(&mut self) -> Result<Vec<AudioFrame>> {
        if self.flushed {
            return Ok(Vec::new());
        }
        self.flushed = true;
        self.stdin = None;
        let deadline = Instant::now() + FLUSH_TIMEOUT;
        let mut frames = Vec::new();
        loop {
            match self.rx.recv_timeout(Duration::from_millis(200)) {
                Ok(chunk) => {
                    if let Some(frame) = self.make_frame(chunk) {
                        frames.push(frame);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    if Instant::now() >= deadline {
                        self.process.kill();
                        return Err(EasyRemoteError::new(
                            ErrorCode::MediaDecoderFailed,
                            "audio decoder did not finish flushing",
                        ));
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        let status = self.process.wait().map_err(|err| {
            EasyRemoteError::new(
                ErrorCode::MediaDecoderFailed,
                format!("audio decoder wait failed: {err}"),
            )
        })?;
        if !status.success() && frames.is_empty() {
            return Err(crate::error::stage_error(
                Stage::AudioDecoder,
                "audio decoder failed without producing samples",
                &self.process.stderr_text(),
            ));
        }
        Ok(frames)
    }

    fn metrics(&self) -> EncoderMetricsSnapshot {
        self.metrics.snapshot()
    }
}

impl std::fmt::Debug for FfmpegAudioDecoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FfmpegAudioDecoder")
            .field("codec", &self.cfg.codec)
            .field("total_samples", &self.total_samples)
            .finish()
    }
}

impl Drop for FfmpegAudioDecoder {
    fn drop(&mut self) {
        self.stdin = None;
        self.process.kill();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adts_frame(payload_len: usize) -> Vec<u8> {
        let total = 7 + payload_len;
        let mut frame = vec![0u8; total];
        frame[0] = 0xff;
        frame[1] = 0xf1; // MPEG-4, layer 0, protection absent
        frame[2] = 0x50;
        frame[3] = ((total >> 11) & 0x03) as u8 | 0x20;
        frame[4] = ((total >> 3) & 0xff) as u8;
        frame[5] = (((total & 0x07) as u8) << 5) | 0x1f;
        frame[6] = 0xfc;
        frame
    }

    #[test]
    fn adts_length_is_parsed() {
        let frame = adts_frame(100);
        assert_eq!(adts_frame_len(&frame), Some(107));
        assert_eq!(adts_frame_len(&frame[..4]), None);
        assert_eq!(adts_frame_len(&[0, 1, 2, 3, 4, 5, 6]), None);
    }

    #[test]
    fn framer_splits_multiple_frames_and_boundaries() {
        let first = adts_frame(20);
        let second = adts_frame(30);
        let mut framer = AdtsFramer::new();
        let mut units = framer.push(&first);
        units.extend(framer.push(&second[..3]));
        units.extend(framer.push(&second[3..]));
        assert_eq!(units.len(), 2);
        assert_eq!(units[0].len(), first.len());
        assert_eq!(units[1].len(), second.len());
        assert!(framer.finish().is_empty());
    }

    #[test]
    fn framer_resynchronises_after_garbage() {
        let frame = adts_frame(16);
        let mut framer = AdtsFramer::new();
        let mut input = vec![0x00, 0x11, 0x22];
        input.extend_from_slice(&frame);
        let units = framer.push(&input);
        assert_eq!(units.len(), 1);
        assert_eq!(units[0], frame);
    }

    #[test]
    fn config_validation_rejects_bad_parameters() {
        let mut cfg = AudioConfig::default();
        assert!(cfg.validate().is_ok());
        cfg.sample_rate = 4_000;
        assert_eq!(
            cfg.validate().unwrap_err().code,
            ErrorCode::MediaProfileUnsupported
        );
        cfg.sample_rate = 48_000;
        cfg.channels = 6;
        assert!(cfg.validate().is_err());
        cfg.channels = 2;
        cfg.bitrate_kbps = 4;
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn missing_binary_maps_to_encoder_unavailable() {
        let cfg = AudioConfig {
            ffmpeg_path: Some(PathBuf::from("/nonexistent/ffmpeg")),
            ..Default::default()
        };
        let err = FfmpegAudioEncoder::new(cfg).unwrap_err();
        assert_eq!(err.code, ErrorCode::MediaEncoderUnavailable);
    }

    #[test]
    fn rejects_frames_with_the_wrong_format() {
        let mut encoder = FfmpegAudioEncoder::new(AudioConfig::default()).unwrap();
        let frame = AudioFrame::new(44_100, 2, vec![0u8; 4_000], 0).unwrap();
        let err = encoder.push_frame(&frame).unwrap_err();
        assert_eq!(err.code, ErrorCode::MediaUnsupportedFormat);
    }
}
