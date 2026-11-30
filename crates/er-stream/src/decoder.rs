//! 解码后端抽象（P7-T2）。
//!
//! 三个平台后端（VideoToolbox / D3D11VA / MediaCodec）实现同一个 [Decoder] trait；
//! 新增后端只加一个 `impl`，调用方（会话层）不改（R2）。
//!
//! 现在落地的是：**trait + 工厂 + 明确的 Unsupported 后端**。
//! 平台后端在各自模块里逐步补齐——没实现就返回 [DecodeError::BackendUnavailable]，
//! 绝不假装成功（否则用户看到的是黑屏而不是错误）。

use crate::frame::VideoFrame;
use crate::VideoUnit;

/// 解码器返回的错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("this platform has no decoder backend for {0} yet")]
    BackendUnavailable(&'static str),
    #[error("the bitstream could not be parsed: {0}")]
    Bitstream(String),
    #[error("the decoder rejected the frame: {0}")]
    DecodeFailed(String),
    #[error("the decoder needs a keyframe before it can start")]
    NeedsKeyframe,
}

/// 一个解码后端。
pub trait Decoder: Send {
    /// 提交一个访问单元；能立刻出帧就返回一帧。
    fn submit(&mut self, unit: &VideoUnit) -> Result<Option<VideoFrame>, DecodeError>;

    /// 冲掉内部缓冲（seek、断流、会话结束时调用）。
    fn flush(&mut self);

    /// 后端名字，进诊断页。
    fn backend_name(&self) -> &'static str;
}

/// 解码后端的选择。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecoderBackend {
    /// 让当前平台自己挑（默认）。
    Auto,
    /// macOS VideoToolbox。
    VideoToolbox,
    /// Windows D3D11VA。
    D3d11va,
    /// Android MediaCodec。
    MediaCodec,
    /// 软件回退（测试与无硬件环境）。
    Software,
}

/// 打开一个解码器。当前只有 [DecoderBackend::Software] 与「明确不可用」两条路。
pub fn open(backend: DecoderBackend) -> Result<Box<dyn Decoder>, DecodeError> {
    match backend {
        DecoderBackend::Software => Ok(Box::new(SoftwareDecoder::default())),
        DecoderBackend::VideoToolbox => {
            #[cfg(target_os = "macos")]
            {
                // VideoToolbox 需要 SPS/PPS 才能建会话，所以这里返回一个「等待参数集」
                // 的包装：第一帧关键帧到达时内部才真正创建解码器。
                Ok(Box::new(crate::videotoolbox::DeferredVideoToolbox::new()))
            }
            #[cfg(not(target_os = "macos"))]
            {
                Err(DecodeError::BackendUnavailable("VideoToolbox (not macOS)"))
            }
        }
        DecoderBackend::D3d11va => Err(DecodeError::BackendUnavailable("D3D11VA (P7-T2)")),
        DecoderBackend::MediaCodec => Err(DecodeError::BackendUnavailable("MediaCodec (P7-T2)")),
        DecoderBackend::Auto => {
            // 平台优先，失败再退软件；两步都失败才报错。
            #[cfg(target_os = "macos")]
            let preferred = DecoderBackend::VideoToolbox;
            #[cfg(target_os = "windows")]
            let preferred = DecoderBackend::D3d11va;
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            let preferred = DecoderBackend::Software;

            match open(preferred) {
                Ok(decoder) => Ok(decoder),
                Err(err) => {
                    tracing::warn!(error = %err, "preferred decoder unavailable; falling back");
                    open(DecoderBackend::Software)
                }
            }
        }
    }
}

/// 软件回退：不做真正的 H.264 解码，只把访问单元原样包成「帧」。
///
/// 用途有两个：在没有硬件解码器的环境里跑通帧管线（P7-T3 契约、队列、统计），
/// 以及给测试一个确定的输入。**它不是产品路径**，诊断页会显示 `software (passthrough)`。
#[derive(Default)]
pub struct SoftwareDecoder {
    saw_keyframe: bool,
    submitted: u64,
}

impl Decoder for SoftwareDecoder {
    fn submit(&mut self, unit: &VideoUnit) -> Result<Option<VideoFrame>, DecodeError> {
        if !self.saw_keyframe {
            if !unit.keyframe {
                return Err(DecodeError::NeedsKeyframe);
            }
            self.saw_keyframe = true;
        }
        self.submitted += 1;
        Ok(Some(VideoFrame::from_planes(
            unit.data.clone(),
            0,
            0,
            unit.pts_us,
            unit.keyframe,
        )))
    }

    fn flush(&mut self) {
        self.saw_keyframe = false;
    }

    fn backend_name(&self) -> &'static str {
        "software (passthrough)"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(keyframe: bool, pts_us: u64) -> VideoUnit {
        VideoUnit {
            keyframe,
            pts_us,
            data: vec![1, 2, 3, 4],
        }
    }

    #[test]
    fn software_decoder_waits_for_a_keyframe() {
        let mut decoder = open(DecoderBackend::Software).expect("software decoder");
        assert!(matches!(
            decoder.submit(&unit(false, 0)),
            Err(DecodeError::NeedsKeyframe)
        ));
        let frame = decoder
            .submit(&unit(true, 1_000))
            .expect("keyframe")
            .expect("frame");
        assert_eq!(frame.pts_us, 1_000);
        assert_eq!(frame.byte_len(), Some(4));
        assert_eq!(decoder.backend_name(), "software (passthrough)");
    }

    #[test]
    fn flush_forces_a_new_keyframe() {
        let mut decoder = open(DecoderBackend::Software).expect("software decoder");
        decoder.submit(&unit(true, 0)).expect("keyframe");
        decoder.flush();
        assert!(matches!(
            decoder.submit(&unit(false, 1)),
            Err(DecodeError::NeedsKeyframe)
        ));
    }

    #[test]
    fn unavailable_backends_say_so_instead_of_pretending() {
        // 两个「还没实现」的后端：必须明确报不可用，不能悄悄返回一个假解码器。
        for (backend, label) in [
            (DecoderBackend::D3d11va, "D3D11VA"),
            (DecoderBackend::MediaCodec, "MediaCodec"),
        ] {
            match open(backend) {
                Err(DecodeError::BackendUnavailable(name)) => {
                    assert!(
                        name.contains(label),
                        "the error must name the backend, got {name}"
                    );
                }
                Err(other) => panic!("unexpected error for {label}: {other}"),
                Ok(_) => panic!("{label} must not be reported as available"),
            }
        }
    }

    /// Auto 必须落到「本平台该用的那个」，而不是一律软件。
    /// 这条同时是 R2 的证据：加后端只动 `open` 的分派，调用方拿到的一直是 `dyn Decoder`。
    #[test]
    fn auto_picks_the_platform_backend() {
        let decoder = open(DecoderBackend::Auto).expect("auto must always find something");
        let name = decoder.backend_name();
        #[cfg(target_os = "macos")]
        assert_eq!(name, "videotoolbox", "macOS must prefer VideoToolbox");
        #[cfg(not(target_os = "macos"))]
        assert_eq!(name, "software (passthrough)", "other platforms fall back");
        assert!(!name.is_empty());
    }

    /// 显式请求某个后端时不允许「被自动替换」：说 Software 就是 Software。
    #[test]
    fn an_explicit_backend_is_not_silently_swapped() {
        let decoder = open(DecoderBackend::Software).expect("software decoder");
        assert_eq!(decoder.backend_name(), "software (passthrough)");
    }

    /// 后端之间可以互换：同一个调用路径只认 `dyn Decoder`。
    #[test]
    fn every_backend_hides_behind_the_same_trait() {
        fn drive(decoder: &mut dyn Decoder) -> Result<Option<VideoFrame>, DecodeError> {
            decoder.submit(&unit(true, 7))
        }
        let mut software = open(DecoderBackend::Software).expect("software");
        assert!(drive(software.as_mut()).is_ok());
        // 平台后端在拿到合法关键帧之前会拒绝，但**不会 panic**——这同样走同一条路径。
        if let Ok(mut platform) = open(DecoderBackend::VideoToolbox) {
            let _ = drive(platform.as_mut());
            platform.flush();
        }
    }
}
