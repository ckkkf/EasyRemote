//! 采集回退与合成帧源的测试（不触碰真实桌面）。

use super::*;
use er_core::error::{EasyRemoteError, ErrorCode};
use er_media::capture::CaptureConfig;

use er_media::PixelFormat;

fn capture_config() -> CaptureConfig {
    CaptureConfig {
        display_index: 0,
        fps: 10,
        width: 320,
        height: 180,
        format: PixelFormat::Bgra,
        capture_cursor: false,
        device_index: None,
    }
}

/// A missing screen-recording permission must degrade to the synthetic
/// source and carry the reason, never abort the session silently.
#[test]
fn platform_failure_degrades_to_synthetic_with_a_reason() {
    let (source, used, fallback) = open_capture_source_with(
        CaptureSourceKind::Platform,
        capture_config(),
        |kind, cfg| match kind {
            CaptureSourceKind::Platform => Err(EasyRemoteError::new(
                ErrorCode::MediaCapturePermission,
                "the OS denied screen recording",
            )),
            CaptureSourceKind::Synthetic => Ok(Box::new(
                er_media::capture::synthetic::SyntheticSource::new(cfg).expect("synthetic"),
            )),
        },
    )
    .expect("synthetic fallback must succeed");

    assert_eq!(used, CaptureSourceKind::Synthetic);
    assert!(
        source.info().synthetic,
        "the fallback source must identify itself as synthetic"
    );
    let reason = fallback.expect("a degraded session must record why");
    assert!(
        reason.contains("ER-5001") || reason.contains("permission"),
        "the reason must carry the ER code: {reason}"
    );
    assert!(reason.contains("screen recording"), "reason text: {reason}");
}

/// A configured synthetic source is never reported as a degradation.
#[test]
fn synthetic_source_is_not_a_fallback() {
    let (_, used, fallback) =
        open_capture_source(CaptureSourceKind::Synthetic, capture_config()).expect("synthetic");
    assert_eq!(used, CaptureSourceKind::Synthetic);
    assert!(fallback.is_none());
}

/// The synthetic source failing is a real error; there is nothing to fall
/// back to.
#[test]
fn synthetic_failure_propagates() {
    let result =
        open_capture_source_with(CaptureSourceKind::Synthetic, capture_config(), |_, _| {
            Err(EasyRemoteError::new(
                ErrorCode::MediaCaptureUnavailable,
                "boom",
            ))
        });
    // Box<dyn FrameSource> is not Debug, so match instead of expect_err.
    match result {
        Ok(_) => panic!("explicitly synthetic capture has nothing to fall back to"),
        Err(err) => assert_eq!(err.code, ErrorCode::MediaCaptureUnavailable),
    }
}

/// The report exposes both the used source and the reason, in JSON.
#[test]
fn host_report_serialises_the_degradation() {
    let report = HostReport {
        session_id: "ses_test".to_string(),
        capture_source: CaptureSourceKind::Synthetic,
        capture_fallback: Some("ER-5001: denied".to_string()),
        ..HostReport::default()
    };
    let json = serde_json::to_value(&report).expect("serialise");
    assert_eq!(json["capture_source"], "synthetic");
    assert_eq!(json["capture_fallback"], "ER-5001: denied");

    let healthy = HostReport::default();
    assert_eq!(healthy.capture_source, CaptureSourceKind::Platform);
    assert!(healthy.capture_fallback.is_none());
}
