//! 平台与探针相关的检查项（从 `doctor.rs` 拆出，R3 单文件 ≤800 行）。
//!
//! 每个检查返回一个 `Check`：状态 + 一句人话 + 证据。
//! 拆出来的原因：这些检查依赖平台 FFI 与探针报告，跟「报告结构 / 参数解析」
//! 完全无关，混在一个文件里改一处要读一千行。

use super::*;

#[cfg(target_os = "macos")]
mod macos {
    //! The two TCC preflights this build depends on. Both are plain C functions
    //! in CoreGraphics; no Objective-C bridge is involved.

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        /// Screen Recording permission (macOS 10.15+). Side-effect free.
        pub fn CGPreflightScreenCaptureAccess() -> bool;
        /// Accessibility permission required to *post* synthetic events.
        pub fn CGPreflightPostEventAccess() -> bool;
    }
}

pub(super) fn screen_recording_check() -> Check {
    #[cfg(target_os = "macos")]
    {
        let granted = unsafe { macos::CGPreflightScreenCaptureAccess() };
        let observed = if granted { "true" } else { "false" };
        let evidence = vec![
            format!("CGPreflightScreenCaptureAccess() = {observed}"),
            "granted per host process: System Settings > Privacy & Security > Screen Recording"
                .to_string(),
        ];
        if granted {
            Check::new(
                "screen_recording",
                Status::Ok,
                "屏幕录制权限已授予，可执行真实采集",
            )
            .with_evidence(evidence)
        } else {
            Check::new(
                "screen_recording",
                Status::Error,
                "缺少屏幕录制权限：真实采集会失败，主持久化配置需降级为 synthetic",
            )
            .with_evidence(evidence)
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        Check::new(
            "screen_recording",
            Status::Warn,
            "本构建只为 macOS 实现了平台采集，此平台无法验证屏幕录制权限",
        )
        .with_evidence(vec![format!(
            "target_os = {}; er-media 采集后端只有 macOS avfoundation 路径",
            std::env::consts::OS
        )])
    }
}

pub(super) fn accessibility_check() -> Check {
    #[cfg(target_os = "macos")]
    {
        let granted = unsafe { macos::CGPreflightPostEventAccess() };
        let observed = if granted { "true" } else { "false" };
        let evidence = vec![
            format!("CGPreflightPostEventAccess() = {observed}"),
            "granted per host process: System Settings > Privacy & Security > Accessibility"
                .to_string(),
        ];
        if granted {
            Check::new(
                "accessibility",
                Status::Ok,
                "辅助功能权限已授予，可注入真实键鼠事件",
            )
            .with_evidence(evidence)
        } else {
            Check::new(
                "accessibility",
                Status::Error,
                "缺少辅助功能权限：输入注入会以 ER-8001 失败（采集/文件/剪贴板不受影响）",
            )
            .with_evidence(evidence)
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        Check::new(
            "accessibility",
            Status::Warn,
            "本构建只为 macOS 实现了输入注入，此平台无法验证辅助功能权限",
        )
        .with_evidence(vec![format!(
            "target_os = {}; macOS 后端用 CGPreflightPostEventAccess 预检，其它平台无等价 API",
            std::env::consts::OS
        )])
    }
}

// ---------------------------------------------------------------------------
// ffmpeg
// ---------------------------------------------------------------------------

/// Encoder names that denote hardware acceleration.
pub fn hardware_encoders(names: &[String]) -> Vec<String> {
    let mut out: Vec<String> = names
        .iter()
        .filter(|name| ProbeReport::is_hardware_encoder(name))
        .cloned()
        .collect();
    out.sort();
    out.dedup();
    out
}

pub(super) fn ffmpeg_check(probe: &ProbeReport) -> Check {
    match &probe.ffmpeg {
        Some(install) => {
            let mut evidence = vec![
                format!("path = {}", install.path.display()),
                format!("version = {}", install.version),
                format!(
                    "encoders = {}, decoders = {}",
                    probe.encoders.len(),
                    probe.decoders.len()
                ),
            ];
            for error in &probe.errors {
                evidence.push(format!("probe warning: {error}"));
            }
            let status = if probe.errors.is_empty() {
                Status::Ok
            } else {
                Status::Warn
            };
            Check::new(
                "ffmpeg",
                status,
                format!("ffmpeg 可用：{}", install.version),
            )
            .with_evidence(evidence)
        }
        None => {
            let mut evidence = vec!["PATH 上未找到 ffmpeg；采集与编解码都无法启动".to_string()];
            evidence.extend(probe.errors.iter().cloned());
            evidence.push("macOS 安装：brew install ffmpeg".to_string());
            Check::new("ffmpeg", Status::Error, "ffmpeg 缺失").with_evidence(evidence)
        }
    }
}

pub(super) fn h264_encoder_check(probe: &ProbeReport) -> Check {
    let hw = hardware_encoders(&probe.encoders);
    let mut evidence = Vec::new();
    if !hw.is_empty() {
        evidence.push(format!("硬件编码器: {}", hw.join(", ")));
    }
    if probe.encoders.is_empty() {
        evidence.push("ffmpeg -encoders 未返回任何编码器".to_string());
    }
    match probe.preferred_h264_encoder() {
        Some(name) => {
            let kind = if ProbeReport::is_hardware_encoder(name) {
                "硬件"
            } else {
                "软件"
            };
            evidence.push(format!(
                "首选 H.264 编码器 = {name}（{kind}）；macOS 候选顺序 h264_videotoolbox -> libx264"
            ));
            Check::new(
                "h264_encoder",
                Status::Ok,
                format!("H.264 编码器可用：{name}（{kind}）"),
            )
            .with_evidence(evidence)
        }
        None => {
            evidence.push("ffmpeg -encoders 中没有任何 H.264 编码器".to_string());
            Check::new(
                "h264_encoder",
                Status::Error,
                "没有可用的 H.264 编码器：视频通道会以 ER-5004 失败",
            )
            .with_evidence(evidence)
        }
    }
}

pub(super) fn capture_devices_check(probe: &ProbeReport) -> Check {
    let screens: Vec<_> = probe.devices_of(DeviceKind::Screen).collect();
    let cameras = probe.devices_of(DeviceKind::Camera).count();
    let microphones = probe.devices_of(DeviceKind::Microphone).count();
    let mut evidence = vec![format!(
        "屏幕设备 {} 个，摄像头 {} 个，麦克风 {} 个",
        screens.len(),
        cameras,
        microphones
    )];
    for device in &screens {
        evidence.push(format!(
            "screen[{}] {} (input_format={})",
            device.index, device.name, device.input_format
        ));
    }
    if screens.is_empty() {
        evidence.push(
            "ffmpeg -list_devices 没有列出屏幕设备：通常是屏幕录制权限未授予，或无活动显示器"
                .to_string(),
        );
        Check::new("capture_devices", Status::Warn, "ffmpeg 未列出屏幕采集设备")
            .with_evidence(evidence)
    } else {
        Check::new(
            "capture_devices",
            Status::Ok,
            format!("ffmpeg 可枚举 {} 个屏幕采集设备", screens.len()),
        )
        .with_evidence(evidence)
    }
}

// ---------------------------------------------------------------------------
// Network
