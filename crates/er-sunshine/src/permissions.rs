//! 被控端权限探测与引导（P6-T7）。
//!
//! 目标很具体：**不允许「黑屏显示已连接」**。开播前先探一次屏幕录制/辅助功能权限，
//! 缺权限就明确报 ER-5001 并给出可操作的引导步骤，而不是让用户对着黑屏猜。
//!
//! 探测原则：
//! * 能真探就真探（macOS 用 ffmpeg 列设备、用 osascript 触发辅助功能调用）；
//! * 探不了就返回 `None`（未知），**不假装成功**——未知由上层决定是否放行；
//! * 探测本身要快（每次几百毫秒），失败不阻塞主流程。

use std::process::Command;

/// 一项权限的状态：有 / 没有 / 探测不了。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Granted,
    Denied,
    Unknown,
}

impl Access {
    pub fn is_denied(self) -> bool {
        self == Access::Denied
    }
}

/// 一次探测的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PermissionStatus {
    pub screen_recording: Access,
    pub accessibility: Access,
}

impl PermissionStatus {
    /// 有没有**明确**缺失的权限（Unknown 不算缺失）。
    pub fn missing(&self) -> bool {
        self.screen_recording.is_denied() || self.accessibility.is_denied()
    }
}

/// 引导步骤（给 UI 直接渲染）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuidanceStep {
    pub title: String,
    pub detail: String,
}

/// 探测当前平台的权限状态。
pub fn probe() -> PermissionStatus {
    #[cfg(target_os = "macos")]
    {
        PermissionStatus {
            screen_recording: probe_screen_recording_macos(),
            accessibility: probe_accessibility_macos(),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        // Windows 没有同类的「一次性授权」模型，采集失败时由 er-media 分类报 5001。
        PermissionStatus {
            screen_recording: Access::Unknown,
            accessibility: Access::Unknown,
        }
    }
}

/// 缺权限时的引导（按平台给出真实路径）。
pub fn guidance(status: PermissionStatus) -> Vec<GuidanceStep> {
    let mut steps = Vec::new();
    if status.screen_recording.is_denied() {
        steps.push(GuidanceStep {
            title: "开启「屏幕录制」权限".to_string(),
            detail: "系统设置 → 隐私与安全性 → 屏幕录制 → 勾选 EasyRemote，然后重新打开应用"
                .to_string(),
        });
    }
    if status.accessibility.is_denied() {
        steps.push(GuidanceStep {
            title: "开启「辅助功能」权限".to_string(),
            detail: "系统设置 → 隐私与安全性 → 辅助功能 → 勾选 EasyRemote（用于键鼠注入）"
                .to_string(),
        });
    }
    steps
}

#[cfg(target_os = "macos")]
fn probe_screen_recording_macos() -> Access {
    // 用 ffmpeg 列 avfoundation 设备：没有屏幕录制权限时它会在 stderr 里明确报授权失败。
    let output = Command::new("ffmpeg")
        .args(["-f", "avfoundation", "-list_devices", "true", "-i", ""])
        .output();
    let Ok(output) = output else {
        return Access::Unknown;
    };
    let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
    if stderr.contains("not authorized") || stderr.contains("permission") {
        return Access::Denied;
    }
    if stderr.contains("capture screen") || stderr.contains("screen") {
        return Access::Granted;
    }
    Access::Unknown
}

#[cfg(target_os = "macos")]
fn probe_accessibility_macos() -> Access {
    // 调一次需要辅助功能权限的 AppleScript：成功即已授权，被拒即缺失。
    let output = Command::new("osascript")
        .args([
            "-e",
            "tell application \"System Events\" to get name of first process",
        ])
        .output();
    let Ok(output) = output else {
        return Access::Unknown;
    };
    if output.status.success() {
        return Access::Granted;
    }
    let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
    if stderr.contains("not allowed") || stderr.contains("assistive") || stderr.contains("1002") {
        return Access::Denied;
    }
    Access::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_only_counts_explicit_denials() {
        let unknown = PermissionStatus {
            screen_recording: Access::Unknown,
            accessibility: Access::Unknown,
        };
        assert!(!unknown.missing());
        let denied = PermissionStatus {
            screen_recording: Access::Denied,
            accessibility: Access::Unknown,
        };
        assert!(denied.missing());
    }

    #[test]
    fn guidance_matches_the_missing_permission() {
        let status = PermissionStatus {
            screen_recording: Access::Denied,
            accessibility: Access::Granted,
        };
        let steps = guidance(status);
        assert_eq!(steps.len(), 1);
        assert!(steps[0].detail.contains("屏幕录制"));
    }

    #[test]
    fn probe_never_panics_on_this_platform() {
        let status = probe();
        // 只要求「能跑完」，具体取值取决于本机是否授权。
        assert!(matches!(
            status.screen_recording,
            Access::Granted | Access::Denied | Access::Unknown
        ));
    }
}
