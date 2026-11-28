//! Synthetic frame source — **test and headless-only, not a capture path**.
//!
//! This source fabricates frames in memory so that the encoder/decoder
//! pipeline can be exercised without screen-recording permission (CI runners)
//! or on machines without a display. It is **not** a production capture
//! implementation and must never be advertised as one:
//!
//! * [`FrameSourceInfo::synthetic`] is `true`, which lets the session layer
//!   refuse to serve it to a real controller;
//! * the timestamps follow a synthetic frame counter, not the wall clock;
//! * the pixels are a deterministic pattern whose last four bytes carry the
//!   frame index so tests can verify ordering and completeness.
//!
//! Every frame is a real BGRA buffer with the configured geometry; nothing is
//! shared or aliased, so encoder tests are honest about the bytes they feed.

use crate::capture::{CaptureConfig, FrameSource, FrameSourceInfo};
use crate::frame::{PixelFormat, VideoFrame};
use crate::metrics::{CaptureMetrics, CaptureMetricsSnapshot};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use std::time::Instant;

/// Painted pattern, mostly useful to make encoded output non-trivial.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntheticPattern {
    /// Horizontal gradient plus a moving box.
    Gradient,
    /// Flat mid-grey frames; compresses to almost nothing.
    Flat,
}

/// Deterministic in-memory frame generator (test-only).
#[derive(Debug)]
pub struct SyntheticSource {
    cfg: CaptureConfig,
    pattern: SyntheticPattern,
    index: u64,
    frame_duration_us: u64,
    metrics: CaptureMetrics,
    started: Instant,
}

impl SyntheticSource {
    pub fn new(cfg: CaptureConfig) -> Result<Self> {
        Self::with_pattern(cfg, SyntheticPattern::Gradient)
    }

    pub fn with_pattern(cfg: CaptureConfig, pattern: SyntheticPattern) -> Result<Self> {
        cfg.validate()?;
        if cfg.format != PixelFormat::Bgra {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaUnsupportedFormat,
                "the synthetic source only produces BGRA frames",
            ));
        }
        let frame_duration_us = cfg.frame_duration_us();
        Ok(Self {
            metrics: CaptureMetrics::new(cfg.fps),
            cfg,
            pattern,
            index: 0,
            frame_duration_us,
            started: Instant::now(),
        })
    }

    /// Number of frames produced so far.
    pub fn produced(&self) -> u64 {
        self.index
    }

    /// Wall-clock time since the source was created. Diagnostics only: frame
    /// timestamps follow the synthetic timeline, not this clock.
    pub fn elapsed(&self) -> std::time::Duration {
        self.started.elapsed()
    }

    fn render(&self) -> Vec<u8> {
        let width = self.cfg.width as usize;
        let height = self.cfg.height as usize;
        let stride = width * 4;
        let mut data = vec![0u8; stride * height];
        let phase = (self.index % 256) as u8;
        match self.pattern {
            SyntheticPattern::Flat => {
                for row in data.chunks_mut(stride) {
                    for px in row.chunks_mut(4) {
                        px[0] = 0x40;
                        px[1] = 0x40;
                        px[2] = 0x40;
                        px[3] = 0xff;
                    }
                }
            }
            SyntheticPattern::Gradient => {
                // A moving vertical band makes the encoded bitstream change
                // every frame, so codec behaviour is observable.
                let band_start = (self.index as usize * 7) % width.max(1);
                let band_end = (band_start + width / 8).min(width);
                for (y, row) in data.chunks_mut(stride).enumerate() {
                    let row_shade = ((y * 255) / height.max(1)) as u8;
                    for (x, px) in row.chunks_mut(4).enumerate() {
                        let in_band = x >= band_start && x < band_end;
                        px[0] = if in_band {
                            0x20
                        } else {
                            row_shade.wrapping_add(phase)
                        };
                        px[1] = if in_band { 0xd0 } else { row_shade };
                        px[2] = if in_band {
                            0x40
                        } else {
                            0x80u8.wrapping_add(phase)
                        };
                        px[3] = 0xff;
                    }
                }
            }
        }
        // Frame marker: tests use it to prove frames arrive in order.
        let marker = (self.index as u32).to_le_bytes();
        let len = data.len();
        data[len - 4..].copy_from_slice(&marker);
        data
    }
}

impl FrameSource for SyntheticSource {
    fn next_frame(&mut self) -> Result<VideoFrame> {
        let latency_start = Instant::now();
        let timestamp_us = self.index * self.frame_duration_us;
        let data = self.render();
        let frame = VideoFrame::new(
            self.cfg.width,
            self.cfg.height,
            self.cfg.width as usize * 4,
            PixelFormat::Bgra,
            data,
            timestamp_us,
            self.cfg.display_index,
        )?;
        self.index += 1;
        self.metrics
            .record_frame(latency_start.elapsed().as_micros() as u64, timestamp_us);
        Ok(frame)
    }

    fn info(&self) -> FrameSourceInfo {
        FrameSourceInfo {
            backend: "synthetic",
            width: self.cfg.width,
            height: self.cfg.height,
            fps: self.cfg.fps,
            format: self.cfg.format,
            display_index: self.cfg.display_index,
            synthetic: true,
        }
    }

    fn metrics(&self) -> CaptureMetricsSnapshot {
        self.metrics.snapshot()
    }

    fn close(&mut self) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> CaptureConfig {
        CaptureConfig {
            width: 64,
            height: 48,
            fps: 30,
            ..Default::default()
        }
    }

    #[test]
    fn generates_requested_geometry_and_format() {
        let mut source = SyntheticSource::new(cfg()).unwrap();
        let frame = source.next_frame().unwrap();
        assert_eq!((frame.width, frame.height), (64, 48));
        assert_eq!(frame.format, PixelFormat::Bgra);
        assert_eq!(frame.data.len(), 64 * 48 * 4);
        assert_eq!(frame.stride, 64 * 4);
        assert_eq!(frame.timestamp_us, 0);
        assert!(source.info().synthetic);
    }

    #[test]
    fn info_marks_the_source_as_synthetic() {
        let source = SyntheticSource::new(cfg()).unwrap();
        let info = source.info();
        assert!(info.synthetic);
        assert_eq!(info.backend, "synthetic");
        assert_eq!(info.fps, 30);
    }

    #[test]
    fn frames_carry_an_increasing_marker() {
        let mut source = SyntheticSource::new(cfg()).unwrap();
        for expected in 0..8u32 {
            let frame = source.next_frame().unwrap();
            let len = frame.data.len();
            let marker = u32::from_le_bytes(frame.data[len - 4..].try_into().unwrap());
            assert_eq!(marker, expected);
            assert_eq!(frame.timestamp_us, expected as u64 * 33_333);
        }
        assert_eq!(source.produced(), 8);
        assert_eq!(source.metrics().frames_captured, 8);
    }

    #[test]
    fn frames_differ_between_ticks() {
        let mut source = SyntheticSource::new(cfg()).unwrap();
        let first = source.next_frame().unwrap();
        let second = source.next_frame().unwrap();
        assert_ne!(first.data, second.data);
        assert!(first.data.len() == second.data.len());
    }

    #[test]
    fn rejects_non_bgra_and_bad_geometry() {
        let mut bad = cfg();
        bad.format = PixelFormat::Nv12;
        assert_eq!(
            SyntheticSource::new(bad).unwrap_err().code,
            ErrorCode::MediaUnsupportedFormat
        );
        let mut bad = cfg();
        bad.fps = 0;
        assert!(SyntheticSource::new(bad).is_err());
    }

    #[test]
    fn flat_pattern_is_uniform_except_the_marker() {
        let mut source = SyntheticSource::with_pattern(cfg(), SyntheticPattern::Flat).unwrap();
        let frame = source.next_frame().unwrap();
        // Compare two rows, ignoring the last four bytes (frame marker).
        let stride = frame.stride;
        assert_eq!(frame.data[..stride - 4], frame.data[stride..2 * stride - 4]);
    }
}
