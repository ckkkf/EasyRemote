//! Frame, pixel-buffer and encoded-unit types shared by every media stage.

use er_core::error::{EasyRemoteError, ErrorCode, Result};
use std::fmt;

/// Pixel layout of a raw video buffer.
///
/// Only the layouts that can be handed to ffmpeg without an extra conversion
/// step are modelled: packed 32-bit RGB and planar NV12.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    /// Packed B, G, R, A in memory order (little-endian 0xAARRGGBB).
    Bgra,
    /// Packed R, G, B, A in memory order.
    Rgba,
    /// 8-bit luma plane followed by interleaved chroma (U, V) plane.
    Nv12,
}

impl PixelFormat {
    /// Stable identifier used in logs and capability advertisements.
    pub const fn as_str(self) -> &'static str {
        match self {
            PixelFormat::Bgra => "bgra",
            PixelFormat::Rgba => "rgba",
            PixelFormat::Nv12 => "nv12",
        }
    }

    /// Name accepted by ffmpeg's `-pix_fmt` option.
    pub const fn rawvideo_name(self) -> &'static str {
        self.as_str()
    }

    /// Bytes per pixel for packed formats, `None` for planar formats.
    pub const fn bytes_per_pixel(self) -> Option<usize> {
        match self {
            PixelFormat::Bgra | PixelFormat::Rgba => Some(4),
            PixelFormat::Nv12 => None,
        }
    }

    /// NV12 requires even dimensions because chroma is subsampled 2x2.
    pub const fn requires_even_dimensions(self) -> bool {
        matches!(self, PixelFormat::Nv12)
    }

    /// Buffer length for a frame with this format and stride.
    pub fn frame_len(self, width: u32, height: u32, stride: usize) -> Option<usize> {
        if width == 0 || height == 0 {
            return None;
        }
        let width = width as usize;
        let height = height as usize;
        match self {
            PixelFormat::Bgra | PixelFormat::Rgba => {
                if stride < width.checked_mul(4)? {
                    return None;
                }
                stride.checked_mul(height)
            }
            PixelFormat::Nv12 => {
                if stride < width
                    || self.requires_even_dimensions()
                        && (!width.is_multiple_of(2) || !height.is_multiple_of(2))
                {
                    return None;
                }
                let luma = stride.checked_mul(height)?;
                // The chroma plane keeps the luma stride and is half as tall.
                Some(luma.checked_add(luma / 2)?)
            }
        }
    }
}

impl fmt::Display for PixelFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One captured or decoded video frame.
///
/// `stride` is the distance between the start of two consecutive rows in
/// bytes; it may exceed `width * bytes_per_pixel`.
#[derive(Clone, PartialEq, Eq)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub format: PixelFormat,
    pub data: Vec<u8>,
    /// Presentation timestamp in microseconds on the producer's clock.
    pub timestamp_us: u64,
    /// Index of the captured display, matching the controller's display list.
    pub display_index: u8,
}

impl VideoFrame {
    /// Build a frame after validating geometry and buffer size.
    pub fn new(
        width: u32,
        height: u32,
        stride: usize,
        format: PixelFormat,
        data: Vec<u8>,
        timestamp_us: u64,
        display_index: u8,
    ) -> Result<Self> {
        let expected = format.frame_len(width, height, stride).ok_or_else(|| {
            EasyRemoteError::new(
                ErrorCode::MediaUnsupportedFormat,
                format!("invalid geometry {width}x{height} for {format} with stride {stride}"),
            )
        })?;
        if data.len() != expected {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaUnsupportedFormat,
                format!("frame buffer is {} bytes, expected {expected}", data.len()),
            )
            .with_detail(format!("{width}x{height} {format} stride={stride}")));
        }
        Ok(Self {
            width,
            height,
            stride,
            format,
            data,
            timestamp_us,
            display_index,
        })
    }

    /// Convenience constructor for a tightly packed BGRA frame.
    pub fn bgra(
        width: u32,
        height: u32,
        data: Vec<u8>,
        timestamp_us: u64,
        display_index: u8,
    ) -> Result<Self> {
        Self::new(
            width,
            height,
            width as usize * 4,
            PixelFormat::Bgra,
            data,
            timestamp_us,
            display_index,
        )
    }

    /// Bytes per row without padding.
    pub fn packed_stride(&self) -> usize {
        match self.format {
            PixelFormat::Bgra | PixelFormat::Rgba => self.width as usize * 4,
            PixelFormat::Nv12 => self.width as usize,
        }
    }

    /// Whether the buffer carries row padding or extra planes.
    pub fn is_packed(&self) -> bool {
        self.stride == self.packed_stride()
    }

    /// Row slice for row-major formats; returns `None` for NV12.
    pub fn row(&self, index: usize) -> Option<&[u8]> {
        if index >= self.height as usize || self.format == PixelFormat::Nv12 {
            return None;
        }
        let start = index * self.stride;
        Some(&self.data[start..start + self.packed_stride()])
    }

    /// Attach a new timestamp without copying pixels (used by pipelines that
    /// re-stamp frames on the send clock).
    pub fn with_timestamp(mut self, timestamp_us: u64) -> Self {
        self.timestamp_us = timestamp_us;
        self
    }

    /// Approximate memory footprint, used by queue accounting.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
}

impl fmt::Debug for VideoFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VideoFrame")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("stride", &self.stride)
            .field("format", &self.format)
            .field("bytes", &self.data.len())
            .field("timestamp_us", &self.timestamp_us)
            .field("display_index", &self.display_index)
            .finish()
    }
}

/// One encoded access unit ready for the transport, in Annex-B byte-stream
/// form (each NAL prefixed with a 4-byte start code).
#[derive(Clone, PartialEq, Eq)]
pub struct EncodedFrame {
    pub data: Vec<u8>,
    /// True when the unit contains an IDR slice and can be decoded standalone.
    pub keyframe: bool,
    /// Presentation timestamp carried over from the source frame.
    pub pts_us: u64,
}

impl fmt::Debug for EncodedFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EncodedFrame")
            .field("bytes", &self.data.len())
            .field("keyframe", &self.keyframe)
            .field("pts_us", &self.pts_us)
            .finish()
    }
}

/// One block of PCM audio, signed 16-bit little-endian interleaved samples.
#[derive(Clone, PartialEq, Eq)]
pub struct AudioFrame {
    pub sample_rate: u32,
    pub channels: u16,
    pub data: Vec<u8>,
    pub timestamp_us: u64,
}

impl AudioFrame {
    pub fn new(sample_rate: u32, channels: u16, data: Vec<u8>, timestamp_us: u64) -> Result<Self> {
        if sample_rate == 0 || channels == 0 {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaUnsupportedFormat,
                "audio frame needs a non-zero sample rate and channel count",
            ));
        }
        let frame_bytes = channels as usize * 2;
        if !data.len().is_multiple_of(frame_bytes) {
            return Err(EasyRemoteError::new(
                ErrorCode::MediaUnsupportedFormat,
                "pcm buffer is not a whole number of sample frames",
            ));
        }
        Ok(Self {
            sample_rate,
            channels,
            data,
            timestamp_us,
        })
    }

    /// Number of sample frames (one sample per channel).
    pub fn samples(&self) -> usize {
        self.data.len() / (self.channels as usize * 2)
    }

    /// Duration covered by this block in microseconds.
    pub fn duration_us(&self) -> u64 {
        self.samples() as u64 * 1_000_000 / self.sample_rate as u64
    }
}

impl fmt::Debug for AudioFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AudioFrame")
            .field("sample_rate", &self.sample_rate)
            .field("channels", &self.channels)
            .field("samples", &self.samples())
            .field("timestamp_us", &self.timestamp_us)
            .finish()
    }
}

/// One encoded audio access unit.
#[derive(Clone, PartialEq, Eq)]
pub struct EncodedAudioFrame {
    pub data: Vec<u8>,
    pub pts_us: u64,
}

impl fmt::Debug for EncodedAudioFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EncodedAudioFrame")
            .field("bytes", &self.data.len())
            .field("pts_us", &self.pts_us)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_frame_len_matches_geometry() {
        assert_eq!(PixelFormat::Bgra.frame_len(16, 8, 64), Some(64 * 8));
        let frame = VideoFrame::bgra(16, 8, vec![0u8; 16 * 4 * 8], 0, 0).unwrap();
        assert_eq!(frame.packed_stride(), 64);
        assert!(frame.is_packed());
        assert_eq!(frame.row(3).unwrap().len(), 64);
        assert!(frame.row(8).is_none());
    }

    #[test]
    fn padded_stride_is_accepted() {
        // 16 px wide but 80 byte rows: capture backends do return padding.
        let frame = VideoFrame::new(16, 2, 80, PixelFormat::Bgra, vec![0u8; 160], 0, 1).unwrap();
        assert!(!frame.is_packed());
        assert_eq!(frame.row(1).unwrap().len(), 64);
    }

    #[test]
    fn wrong_buffer_size_is_rejected() {
        let err = VideoFrame::bgra(4, 4, vec![0u8; 10], 0, 0).unwrap_err();
        assert_eq!(err.code, ErrorCode::MediaUnsupportedFormat);

        let err = VideoFrame::new(0, 4, 16, PixelFormat::Bgra, vec![], 0, 0).unwrap_err();
        assert_eq!(err.code, ErrorCode::MediaUnsupportedFormat);
    }

    #[test]
    fn nv12_requires_even_dimensions() {
        assert!(PixelFormat::Nv12.frame_len(3, 2, 3).is_none());
        assert_eq!(PixelFormat::Nv12.frame_len(4, 2, 4), Some(4 * 2 + 4));
        assert!(PixelFormat::Nv12.bytes_per_pixel().is_none());
    }

    #[test]
    fn audio_frame_accounting() {
        let frame = AudioFrame::new(48_000, 2, vec![0u8; 48_000 * 4 / 100], 0).unwrap();
        assert_eq!(frame.samples(), 480);
        assert_eq!(frame.duration_us(), 10_000);
        assert!(AudioFrame::new(0, 2, vec![], 0).is_err());
        assert!(AudioFrame::new(48_000, 2, vec![0u8; 3], 0).is_err());
    }
}
