//! Capability negotiation and session permissions.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Operating-system family of a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    Windows,
    Macos,
    Linux,
    Android,
    Ios,
    Web,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "windows") {
            Platform::Windows
        } else if cfg!(target_os = "macos") {
            Platform::Macos
        } else if cfg!(target_os = "ios") {
            Platform::Ios
        } else if cfg!(target_os = "android") {
            Platform::Android
        } else {
            Platform::Linux
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Platform::Windows => "windows",
            Platform::Macos => "macos",
            Platform::Linux => "linux",
            Platform::Android => "android",
            Platform::Ios => "ios",
            Platform::Web => "web",
        }
    }

    /// Whether a device of this platform can act as a host (share its screen).
    pub fn can_host(self) -> bool {
        match self {
            Platform::Windows | Platform::Macos | Platform::Linux | Platform::Android => true,
            // iOS can only host through the ReplayKit broadcast extension, which
            // is not part of V1.0. Web cannot host at all.
            Platform::Ios | Platform::Web => false,
        }
    }
}

impl fmt::Display for Platform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One encoder the device can use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncoderCapability {
    pub codec: String,
    pub hardware: bool,
    /// Backend identifier, e.g. "videotoolbox", "nvenc", "libx264", "mediacodec".
    pub backend: String,
    pub max_width: u32,
    pub max_height: u32,
    pub max_fps: u32,
}

/// What a device can do, advertised on registration and session setup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// 设备能力描述。
///
/// **这个结构是「透传」的**：服务端只读 `platform` / `os_version` / `app_version` / `can_host`，
/// 其余 13 个字段（编码器、解码器、剪贴板、手柄、多显示器…）**原样存库再原样返回**，
/// 由客户端拿去做决策（比如主控端问「这台被控端支不支持 HEVC」）。
///
/// 所以「服务端没读某个字段」**不是死代码**，别顺手删——删了客户端就少一条判断依据。
pub struct Capabilities {
    pub platform: Platform,
    pub os_version: String,
    pub arch: String,
    pub app_version: String,
    pub can_host: bool,
    pub can_control: bool,
    pub capture_backends: Vec<String>,
    pub encoders: Vec<EncoderCapability>,
    pub decoders: Vec<String>,
    pub audio_capture: bool,
    pub audio_playback: bool,
    pub clipboard_text: bool,
    pub clipboard_image: bool,
    pub file_transfer: bool,
    pub gamepad: bool,
    pub multiple_displays: bool,
    pub hardware_cursor: bool,
}

impl Capabilities {
    /// Minimal capability description for a platform, used when the real probe
    /// has not run yet. The agent replaces this with probed values before it
    /// registers; the placeholder must never be sent as if it were probed.
    pub fn baseline(platform: Platform) -> Self {
        Self {
            platform,
            os_version: String::new(),
            arch: std::env::consts::ARCH.to_string(),
            app_version: er_core::version::APP_VERSION.to_string(),
            can_host: platform.can_host(),
            can_control: true,
            capture_backends: Vec::new(),
            encoders: Vec::new(),
            decoders: Vec::new(),
            audio_capture: false,
            audio_playback: false,
            clipboard_text: false,
            clipboard_image: false,
            file_transfer: true,
            gamepad: false,
            multiple_displays: false,
            hardware_cursor: false,
        }
    }
}

/// Permission bits granted to a controller for one session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SessionPermissions {
    pub video: bool,
    pub audio: bool,
    pub input: bool,
    pub clipboard: bool,
    pub files: bool,
    /// When false the controller may only download files from the host.
    pub files_write: bool,
}

impl Default for SessionPermissions {
    fn default() -> Self {
        Self {
            video: true,
            audio: true,
            input: true,
            clipboard: false,
            files: true,
            files_write: false,
        }
    }
}

impl SessionPermissions {
    /// View-only preset.
    pub fn view_only() -> Self {
        Self {
            video: true,
            audio: true,
            input: false,
            clipboard: false,
            files: false,
            files_write: false,
        }
    }

    /// Full control preset (still not clipboard or host-write by default).
    pub fn control() -> Self {
        Self::default()
    }

    /// Encode as compact bit flags for tickets.
    pub fn to_bits(self) -> u8 {
        (self.video as u8)
            | (self.audio as u8) << 1
            | (self.input as u8) << 2
            | (self.clipboard as u8) << 3
            | (self.files as u8) << 4
            | (self.files_write as u8) << 5
    }

    pub fn from_bits(bits: u8) -> Self {
        Self {
            video: bits & 1 != 0,
            audio: bits & 2 != 0,
            input: bits & 4 != 0,
            clipboard: bits & 8 != 0,
            files: bits & 16 != 0,
            files_write: bits & 32 != 0,
        }
    }

    /// Human readable summary used in approval dialogs.
    pub fn summary(self) -> String {
        let mut parts = Vec::new();
        if self.video {
            parts.push("screen");
        }
        if self.audio {
            parts.push("audio");
        }
        if self.input {
            parts.push("input");
        }
        if self.clipboard {
            parts.push("clipboard");
        }
        if self.files {
            parts.push(if self.files_write {
                "files (read/write)"
            } else {
                "files (read)"
            });
        }
        if parts.is_empty() {
            "no permissions".to_string()
        } else {
            parts.join(", ")
        }
    }
}

/// A display as reported by the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub index: u8,
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// Physical refresh rate in millihertz (60 Hz = 60000).
    pub refresh_mhz: u32,
    pub primary: bool,
    pub scale_factor_milli: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_bits_roundtrip() {
        for bits in 0u8..64 {
            let perms = SessionPermissions::from_bits(bits);
            assert_eq!(perms.to_bits(), bits, "bits {bits}");
        }
    }

    #[test]
    fn view_only_is_read_only() {
        let p = SessionPermissions::view_only();
        assert!(p.video);
        assert!(!p.input);
        assert!(!p.files);
        assert_eq!(p.summary(), "screen, audio");
    }

    #[test]
    fn summary_mentions_file_mode() {
        let p = SessionPermissions {
            files: true,
            files_write: true,
            ..Default::default()
        };
        assert!(p.summary().contains("read/write"));
    }

    #[test]
    fn platform_host_matrix() {
        assert!(Platform::Macos.can_host());
        assert!(Platform::Windows.can_host());
        assert!(!Platform::Ios.can_host());
        assert!(!Platform::Web.can_host());
    }

    #[test]
    fn capabilities_json_roundtrip() {
        let caps = Capabilities::baseline(Platform::Macos);
        let json = serde_json::to_string(&caps).unwrap();
        let back: Capabilities = serde_json::from_str(&json).unwrap();
        assert_eq!(caps, back);
    }
}
