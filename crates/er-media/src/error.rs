//! Mapping between ffmpeg failures and the ER error registry.
//!
//! ffmpeg reports everything through a single stderr stream, so the pipeline
//! has to classify text to hand the user an actionable ER code:
//!
//! * missing screen-recording / microphone permission -> ER-5001;
//! * missing binary, missing device, closed pipe -> ER-5002 / ER-5004 / ER-5006;
//! * codec started but failed mid-stream -> ER-5005 / ER-5007;
//! * unknown pixel layout -> ER-5008.
//!
//! Classification is deliberately conservative: an unknown message keeps the
//! stage's default code instead of guessing a permission error.

use er_core::error::{EasyRemoteError, ErrorCode};

/// Which pipeline stage produced a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Capture,
    VideoEncoder,
    VideoDecoder,
    AudioEncoder,
    AudioDecoder,
}

impl Stage {
    /// Code used when the stage cannot be started at all.
    pub const fn unavailable_code(self) -> ErrorCode {
        match self {
            Stage::Capture => ErrorCode::MediaCaptureUnavailable,
            Stage::VideoEncoder | Stage::AudioEncoder => ErrorCode::MediaEncoderUnavailable,
            Stage::VideoDecoder | Stage::AudioDecoder => ErrorCode::MediaDecoderUnavailable,
        }
    }

    /// Code used when the stage started but failed while running.
    pub const fn failed_code(self) -> ErrorCode {
        match self {
            Stage::Capture => ErrorCode::MediaCaptureUnavailable,
            Stage::VideoEncoder | Stage::AudioEncoder => ErrorCode::MediaEncoderFailed,
            Stage::VideoDecoder | Stage::AudioDecoder => ErrorCode::MediaDecoderFailed,
        }
    }

    /// Code used when the platform denied a capture permission.
    pub const fn permission_code(self) -> ErrorCode {
        match self {
            Stage::Capture => ErrorCode::MediaCapturePermission,
            Stage::VideoEncoder | Stage::AudioEncoder => ErrorCode::MediaEncoderUnavailable,
            Stage::VideoDecoder | Stage::AudioDecoder => ErrorCode::MediaDecoderUnavailable,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Stage::Capture => "capture",
            Stage::VideoEncoder => "video-encoder",
            Stage::VideoDecoder => "video-decoder",
            Stage::AudioEncoder => "audio-encoder",
            Stage::AudioDecoder => "audio-decoder",
        }
    }
}

/// Substrings that mean "the OS denied access" rather than "ffmpeg is broken".
const PERMISSION_MARKERS: &[&str] = &[
    "not authorized",
    "not authorised",
    "operation not permitted",
    "permission denied",
    "screen recording",
    "screencapturekit",
    "tcc",
    "access is denied",
    "input/output error: permission",
    "failed to get screen capture permission",
];

/// Classify a captured stderr tail; `None` means "no specific match".
pub fn classify_ffmpeg_stderr(stderr: &str) -> Option<ErrorCode> {
    let lowered = stderr.to_ascii_lowercase();
    if PERMISSION_MARKERS
        .iter()
        .any(|marker| lowered.contains(marker))
    {
        return Some(ErrorCode::MediaCapturePermission);
    }
    if lowered.contains("unknown encoder") || lowered.contains("encoder not found") {
        return Some(ErrorCode::MediaEncoderUnavailable);
    }
    if lowered.contains("unknown decoder") || lowered.contains("decoder not found") {
        return Some(ErrorCode::MediaDecoderUnavailable);
    }
    if lowered.contains("unknown pixel format")
        || lowered.contains("invalid pixel format")
        || lowered.contains("unsupported pixel format")
    {
        return Some(ErrorCode::MediaUnsupportedFormat);
    }
    if lowered.contains("could not find video device")
        || lowered.contains("no such device")
        || lowered.contains("device not found")
    {
        return Some(ErrorCode::MediaDisplayNotFound);
    }
    None
}

/// Build an error for a stage, preferring a classified code over the default.
pub fn stage_error(stage: Stage, message: impl Into<String>, stderr: &str) -> EasyRemoteError {
    let code = classify_ffmpeg_stderr(stderr).unwrap_or_else(|| stage.failed_code());
    // The permission code is only meaningful for capture; keep the stage's code
    // for encoder / decoder failures even if stderr mentions "permission denied"
    // (e.g. a sandboxed ffmpeg refusing a temp file).
    let code = if code == ErrorCode::MediaCapturePermission && stage != Stage::Capture {
        stage.failed_code()
    } else {
        code
    };
    let mut err = EasyRemoteError::new(code, message);
    let detail = stderr.trim();
    if !detail.is_empty() {
        // Bound the detail so a chatty ffmpeg cannot blow up the error payload.
        let truncated: String = detail
            .chars()
            .rev()
            .take(2_000)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        err = err.with_detail(truncated);
    }
    err
}

/// Error for a stage that could not be started.
pub fn start_error(stage: Stage, message: impl Into<String>, stderr: &str) -> EasyRemoteError {
    let classified = classify_ffmpeg_stderr(stderr);
    let code = match classified {
        Some(ErrorCode::MediaCapturePermission) => stage.permission_code(),
        Some(ErrorCode::MediaEncoderUnavailable) | Some(ErrorCode::MediaDecoderUnavailable) => {
            classified.unwrap_or_else(|| stage.unavailable_code())
        }
        Some(ErrorCode::MediaUnsupportedFormat) => ErrorCode::MediaUnsupportedFormat,
        Some(ErrorCode::MediaDisplayNotFound) => ErrorCode::MediaDisplayNotFound,
        _ => stage.unavailable_code(),
    };
    let mut err = EasyRemoteError::new(code, message);
    let detail = stderr.trim();
    if !detail.is_empty() {
        err = err.with_detail(detail.to_string());
    }
    err
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_markers_map_to_5001() {
        let stderr = "[avfoundation @ 0x1] Not authorized to capture screen";
        assert_eq!(
            classify_ffmpeg_stderr(stderr),
            Some(ErrorCode::MediaCapturePermission)
        );
        let err = start_error(Stage::Capture, "cannot open screen", stderr);
        assert_eq!(err.code, ErrorCode::MediaCapturePermission);
        assert_eq!(err.code.number(), 5001);
    }

    #[test]
    fn unknown_encoder_maps_to_5004() {
        let err = start_error(
            Stage::VideoEncoder,
            "spawn failed",
            "Unknown encoder 'h264_magic'",
        );
        assert_eq!(err.code, ErrorCode::MediaEncoderUnavailable);
        assert_eq!(err.code.number(), 5004);
    }

    #[test]
    fn permission_for_encoder_keeps_encoder_code() {
        // "Permission denied" while starting an encoder must not surface as a
        // screen-capture permission problem.
        let err = start_error(Stage::VideoEncoder, "boom", "Permission denied");
        assert_eq!(err.code, ErrorCode::MediaEncoderUnavailable);
    }

    #[test]
    fn mid_stream_failure_keeps_stage_failed_code() {
        let err = stage_error(Stage::VideoDecoder, "decoder died", "Invalid NAL unit size");
        assert_eq!(err.code, ErrorCode::MediaDecoderFailed);
        assert_eq!(err.code.number(), 5007);
        assert!(err.detail.is_some());
    }

    #[test]
    fn display_not_found_is_reported() {
        let stderr = "Could not find video device with name [9999] among input";
        let err = start_error(Stage::Capture, "device probe failed", stderr);
        assert_eq!(err.code, ErrorCode::MediaDisplayNotFound);
        assert_eq!(err.code.number(), 5003);
    }

    #[test]
    fn detail_is_bounded() {
        let noisy = "x".repeat(10_000);
        let err = stage_error(Stage::VideoEncoder, "boom", &noisy);
        assert!(err.detail.as_deref().unwrap().len() <= 2_000);
    }
}
