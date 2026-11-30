//! Frame sources.
//!
//! A [`FrameSource`] delivers raw [`VideoFrame`]s on demand. Production hosts
//! use [`macos_ffmpeg::MacFfmpegCapture`] on macOS (ffmpeg `avfoundation`,
//! screen device) and [`windows_ffmpeg::WindowsFfmpegCapture`] on Windows
//! (ffmpeg `gdigrab`, `desktop` input).
//! [`synthetic::SyntheticSource`] exists only for tests and headless CI; it is
//! explicitly not a capture path and is flagged as such in
//! [`FrameSourceInfo::synthetic`].

pub mod synthetic;

pub use synthetic::SyntheticSource;

#[cfg(target_os = "macos")]
pub mod macos_ffmpeg;

#[cfg(target_os = "windows")]
pub mod windows_ffmpeg;

use crate::frame::{PixelFormat, VideoFrame};
use crate::metrics::CaptureMetricsSnapshot;
use er_core::error::{EasyRemoteError, ErrorCode, Result};

/// Requested capture parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureConfig {
    /// Display ordinal within the platform's screen list (0 = primary).
    pub display_index: u8,
    pub fps: u32,
    /// Output width after scaling; the target frame size on the wire.
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub capture_cursor: bool,
    /// Override the platform device index (normally resolved from the probe).
    pub device_index: Option<u32>,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            display_index: 0,
            fps: 30,
            width: 1920,
            height: 1080,
            format: PixelFormat::Bgra,
            capture_cursor: true,
            device_index: None,
        }
    }
}

impl CaptureConfig {
    /// Bounds-check the request before an ffmpeg process is started.
    pub fn validate(&self) -> Result<()> {
        if !(1..=120).contains(&self.fps) {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaProfileUnsupported,
                format!("capture fps {} outside 1..=120", self.fps),
            ));
        }
        if self.width == 0 || self.height == 0 || self.width > 7680 || self.height > 4320 {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaProfileUnsupported,
                format!(
                    "capture size {}x{} is out of range",
                    self.width, self.height
                ),
            ));
        }
        if self.format.requires_even_dimensions()
            && (!self.width.is_multiple_of(2) || !self.height.is_multiple_of(2))
        {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaProfileUnsupported,
                format!("{} capture needs even dimensions", self.format),
            ));
        }
        Ok(())
    }

    /// Frame duration implied by the configured rate.
    pub fn frame_duration_us(&self) -> u64 {
        1_000_000 / self.fps.max(1) as u64
    }
}

/// Static description of a frame source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameSourceInfo {
    pub backend: &'static str,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub format: PixelFormat,
    pub display_index: u8,
    /// True only for the synthetic test source. Production sources report
    /// `false` so a host can refuse to advertise anything else.
    pub synthetic: bool,
}

/// A source of raw frames.
pub trait FrameSource: Send {
    /// Block until the next frame is available.
    fn next_frame(&mut self) -> Result<VideoFrame>;
    fn info(&self) -> FrameSourceInfo;
    fn metrics(&self) -> CaptureMetricsSnapshot;
    /// Stop the source explicitly. Dropping has the same effect, but `close`
    /// lets callers observe teardown errors.
    fn close(&mut self) -> Result<()> {
        Ok(())
    }
}

/// Error helper shared by the source implementations.
pub(crate) fn ended_error(backend: &str, detail: &str) -> EasyRemoteError {
    let mut err = EasyRemoteError::new(
        ErrorCode::MediaCaptureUnavailable,
        format!("{backend} stopped producing frames"),
    );
    if !detail.trim().is_empty() {
        err = err.with_detail(detail.to_string());
    }
    err
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_fps_and_geometry() {
        let mut cfg = CaptureConfig::default();
        assert!(cfg.validate().is_ok());
        cfg.fps = 0;
        assert_eq!(
            cfg.validate().unwrap_err().code,
            ErrorCode::MediaProfileUnsupported
        );
        cfg.fps = 30;
        cfg.width = 0;
        assert!(cfg.validate().is_err());
        cfg.width = 1920;
        cfg.height = 5000;
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn nv12_requires_even_sizes() {
        let mut cfg = CaptureConfig {
            format: PixelFormat::Nv12,
            width: 641,
            height: 480,
            ..Default::default()
        };
        assert!(cfg.validate().is_err());
        cfg.width = 640;
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn frame_duration_follows_the_rate() {
        let cfg = CaptureConfig {
            fps: 30,
            ..Default::default()
        };
        assert_eq!(cfg.frame_duration_us(), 33_333);
        let cfg = CaptureConfig {
            fps: 60,
            ..Default::default()
        };
        assert_eq!(cfg.frame_duration_us(), 16_666);
    }
}
