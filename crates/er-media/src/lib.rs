//! Screen / audio capture, encode, decode pipeline.
//!
//! The pipeline is built on real operating-system facilities:
//!
//! * capture: ffmpeg's `avfoundation` input on macOS (screen + mic), with the
//!   device list discovered at runtime from ffmpeg itself;
//! * encode / decode: ffmpeg child processes driven over anonymous pipes with
//!   raw `bgra` / `yuv420p` payloads, so every byte on the wire is produced by a
//!   real codec;
//! * probe: every capability (binary present, encoder list, capture devices) is
//!   queried from the installed ffmpeg, never hard-coded.
//!
//! Module map:
//! * [frame]: pixel buffer, encoded unit and audio types;
//! * [annexb]: incremental Annex-B NAL scanner and access-unit assembler;
//! * [h264]: minimal H.264 bitstream parsing (SPS dimensions, slice headers);
//! * [backends]: ffmpeg discovery and capability probe;
//! * [capture]: [capture::FrameSource] plus the macOS ffmpeg and synthetic
//!   implementations;
//! * [encode] / [decode]: video encoders and decoders;
//! * [audio]: audio encoder / decoder;
//! * [metrics]: capture and encoder counters;
//! * [error]: ffmpeg failure classification into the ER code registry.
//!
//! Requirements: ffmpeg 5.0 or newer (the decoder relies on `-fps_mode`); the
//! binary on `PATH` is used as-is and its capabilities are probed, never
//! assumed.
//!
//! The crate is intentionally synchronous: capture and codec drivers are
//! blocking file descriptors, and wrapping them in an async runtime would only
//! move the blocking call into a thread pool. Async callers (er-agent) should
//! run a pipeline on a dedicated thread.

pub mod annexb;
pub mod audio;
pub mod backends;
pub mod capability;
pub mod capture;
pub mod decode;
pub mod encode;
pub mod error;
pub mod frame;
pub mod h264;
pub mod metrics;
mod process;

pub use audio::{
    AdtsFramer, AudioCodec, AudioConfig, AudioDecoder, AudioEncoder, FfmpegAudioDecoder,
    FfmpegAudioEncoder,
};
pub use backends::{CaptureDevice, DeviceKind, ProbeReport};
pub use capture::{CaptureConfig, FrameSource, FrameSourceInfo};
pub use decode::{DecodedFrame, Decoder, DecoderConfig, FfmpegDecoder};
pub use encode::{Encoder, EncoderConfig, FfmpegEncoder, VideoCodec};
pub use error::{classify_ffmpeg_stderr, Stage};
pub use frame::{AudioFrame, EncodedAudioFrame, EncodedFrame, PixelFormat, VideoFrame};
pub use metrics::{CaptureMetrics, CaptureMetricsSnapshot, EncoderMetrics, EncoderMetricsSnapshot};
