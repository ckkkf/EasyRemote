//! Configuration model shared by client and host agent.
//!
//! Rules:
//! * every field has a safe default,
//! * persisted files are JSON (diff-able, no extra dependency),
//! * environment variables override file values for container/CI use,
//! * invalid values fail loudly at load time instead of silently degrading.

use crate::error::{EasyRemoteError, ErrorCode, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Default control-plane endpoint used by development builds.
pub const DEFAULT_SERVER_URL: &str = "http://127.0.0.1:8787";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClientConfig {
    pub server_url: String,
    pub device_name: String,
    pub data_dir: PathBuf,
    pub network: NetworkConfig,
    pub capture: CaptureConfig,
    pub stream: StreamConfig,
    pub audio: AudioConfig,
    pub files: FileConfig,
    pub clipboard: ClipboardConfig,
    pub input: InputConfig,
    pub log: LogConfig,
    pub control: ControlConfig,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            server_url: DEFAULT_SERVER_URL.to_string(),
            device_name: default_device_name(),
            data_dir: default_data_dir(),
            network: NetworkConfig::default(),
            capture: CaptureConfig::default(),
            stream: StreamConfig::default(),
            audio: AudioConfig::default(),
            files: FileConfig::default(),
            clipboard: ClipboardConfig::default(),
            input: InputConfig::default(),
            log: LogConfig::default(),
            control: ControlConfig::default(),
        }
    }
}

fn default_device_name() -> String {
    let host = std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "EasyRemote Device".to_string());
    host
}

fn default_data_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join("Library/Application Support/EasyRemote");
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("EasyRemote");
        }
    }
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(xdg).join("easyremote");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".config/easyremote");
    }
    PathBuf::from(".easyremote")
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NetworkConfig {
    /// Preferred local UDP port for media (0 = ephemeral).
    pub media_port: u16,
    /// STUN servers used to discover the server-reflexive candidate.
    pub stun_servers: Vec<String>,
    /// Maximum time to wait for all candidate gathering.
    pub candidate_timeout_ms: u64,
    /// Interval between connectivity checks while establishing a path.
    pub probe_interval_ms: u64,
    /// Number of failed probes before a path is declared dead.
    pub probe_fail_threshold: u32,
    /// Enable relay fallback when direct paths fail.
    pub relay_fallback: bool,
    /// Preferred address family. "auto" | "ipv4" | "ipv6".
    pub address_family: String,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            media_port: 0,
            stun_servers: vec!["stun:stun.l.google.com:19302".to_string()],
            candidate_timeout_ms: 3000,
            probe_interval_ms: 500,
            probe_fail_threshold: 3,
            relay_fallback: true,
            address_family: "auto".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CaptureConfig {
    /// Backend identifier: "auto" | "ffmpeg" | "synthetic".
    pub backend: String,
    /// Capture frame rate requested from the OS.
    pub fps: u32,
    /// Display index, -1 = primary, -2 = all displays (backend dependent).
    pub display: i32,
    /// Capture cursor.
    pub cursor: bool,
    /// Downscale before encoding (1 = native).
    pub scale: f32,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            backend: "auto".to_string(),
            fps: 60,
            display: -1,
            cursor: true,
            scale: 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
}

impl VideoCodec {
    pub fn as_str(self) -> &'static str {
        match self {
            VideoCodec::H264 => "h264",
            VideoCodec::Hevc => "hevc",
            VideoCodec::Av1 => "av1",
        }
    }

    /// ffmpeg encoder name for the platform.
    pub fn ffmpeg_encoder(self, hardware: bool) -> &'static str {
        match (self, hardware) {
            (VideoCodec::H264, true) => "h264_videotoolbox",
            (VideoCodec::H264, false) => "libx264",
            (VideoCodec::Hevc, true) => "hevc_videotoolbox",
            (VideoCodec::Hevc, false) => "libx265",
            (VideoCodec::Av1, _) => "libsvtav1",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StreamConfig {
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Target video bitrate in kbit/s.
    pub bitrate_kbps: u32,
    /// Keyframe interval in frames.
    pub keyframe_interval: u32,
    /// Allow hardware encoder selection.
    pub hardware: bool,
    /// Quality preset: "speed" | "balanced" | "quality".
    pub preset: String,
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            codec: VideoCodec::H264,
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 12_000,
            keyframe_interval: 120,
            hardware: true,
            preset: "balanced".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioConfig {
    pub enabled: bool,
    pub codec: String,
    pub bitrate_kbps: u32,
    pub sample_rate: u32,
    pub channels: u16,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            codec: "opus".to_string(),
            bitrate_kbps: 128,
            sample_rate: 48_000,
            channels: 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FileConfig {
    /// Directory the host exposes for inbound files.
    pub receive_dir: PathBuf,
    /// Directory the host may send from.
    pub send_root: PathBuf,
    pub max_concurrent_transfers: usize,
    pub chunk_size: u32,
    /// Behaviour when the destination exists: "rename" | "overwrite" | "skip" | "ask".
    pub conflict_policy: String,
    /// Refuse transfers larger than this (bytes); 0 disables the limit.
    pub max_file_bytes: u64,
}

impl Default for FileConfig {
    fn default() -> Self {
        Self {
            receive_dir: PathBuf::from("EasyRemote"),
            send_root: PathBuf::from(""),
            max_concurrent_transfers: 2,
            chunk_size: 256 * 1024,
            conflict_policy: "rename".to_string(),
            max_file_bytes: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClipboardConfig {
    pub enabled: bool,
    pub text_enabled: bool,
    /// Image sync is out of scope for V1.0 and must stay false until a
    /// platform-specific implementation exists.
    pub image_enabled: bool,
    /// Maximum accepted text payload in bytes.
    pub max_text_bytes: usize,
    /// Poll interval used by the platform clipboard watcher.
    pub poll_interval_ms: u64,
}

impl Default for ClipboardConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            text_enabled: true,
            image_enabled: false,
            max_text_bytes: 512 * 1024,
            poll_interval_ms: 400,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InputConfig {
    pub enabled: bool,
    /// "absolute" | "relative"
    pub mouse_mode: String,
    /// Block local input while a remote session is active (host side).
    pub lock_local_input: bool,
    /// Seconds of inactivity before a session is closed automatically (0 = never).
    pub idle_timeout_secs: u64,
}

impl Default for InputConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            mouse_mode: "absolute".to_string(),
            lock_local_input: false,
            idle_timeout_secs: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LogConfig {
    /// error | warn | info | debug | trace
    pub level: String,
    pub json: bool,
    /// Extra fields that must never be logged in clear text.
    pub redact: Vec<String>,
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            level: "info".to_string(),
            json: false,
            redact: vec![],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ControlConfig {
    /// Heartbeat period towards the control plane.
    pub heartbeat_ms: u64,
    /// Reconnect backoff floor/ceiling.
    pub reconnect_backoff_ms: u64,
    pub reconnect_backoff_max_ms: u64,
    /// Require the host to explicitly approve every incoming session.
    pub require_approval: bool,
    /// Seconds a session ticket stays valid.
    pub session_ticket_ttl_secs: u64,
}

impl Default for ControlConfig {
    fn default() -> Self {
        Self {
            heartbeat_ms: 15_000,
            reconnect_backoff_ms: 500,
            reconnect_backoff_max_ms: 30_000,
            require_approval: true,
            session_ticket_ttl_secs: 120,
        }
    }
}

impl ClientConfig {
    /// Load from an explicit path, applying environment overrides afterwards.
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let raw = std::fs::read_to_string(path).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                EasyRemoteError::new(
                    ErrorCode::ConfigMissing,
                    format!("configuration file not found: {}", path.display()),
                )
            } else {
                EasyRemoteError::new(
                    ErrorCode::ConfigInvalid,
                    format!("cannot read configuration {}: {err}", path.display()),
                )
            }
        })?;
        let mut cfg: Self = serde_json::from_str(&raw).map_err(|err| {
            EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                format!("invalid configuration {}: {err}", path.display()),
            )
        })?;
        cfg.apply_env();
        cfg.validate()?;
        Ok(cfg)
    }

    /// Load without a file if it is missing, otherwise behave like load().
    pub fn load_or_default(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if path.exists() {
            Self::load(path)
        } else {
            let mut cfg = Self::default();
            cfg.apply_env();
            Ok(cfg)
        }
    }

    /// Persist without secrets (this file never holds credentials).
    pub fn save(&self, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|err| {
                    EasyRemoteError::new(
                        ErrorCode::InternalStorage,
                        format!("cannot create {}: {err}", parent.display()),
                    )
                })?;
            }
        }
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(path, json + "\n").map_err(|err| {
            EasyRemoteError::new(
                ErrorCode::InternalStorage,
                format!("cannot write {}: {err}", path.display()),
            )
        })
    }

    fn apply_env(&mut self) {
        if let Ok(v) = std::env::var("ER_SERVER_URL") {
            if !v.trim().is_empty() {
                self.server_url = v;
            }
        }
        if let Ok(v) = std::env::var("ER_DEVICE_NAME") {
            if !v.trim().is_empty() {
                self.device_name = v;
            }
        }
        if let Ok(v) = std::env::var("ER_DATA_DIR") {
            if !v.trim().is_empty() {
                self.data_dir = PathBuf::from(v);
            }
        }
        if let Ok(v) = std::env::var("ER_LOG_LEVEL") {
            if !v.trim().is_empty() {
                self.log.level = v;
            }
        }
    }

    /// Validate cross-field invariants.
    pub fn validate(&self) -> Result<()> {
        if !(self.server_url.starts_with("http://") || self.server_url.starts_with("https://")) {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "server_url must start with http:// or https://",
            ));
        }
        if self.stream.fps == 0 || self.stream.fps > 240 {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "stream.fps must be within 1..=240",
            ));
        }
        if self.stream.width == 0 || self.stream.height == 0 {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "stream width/height must be non-zero",
            ));
        }
        if self.stream.bitrate_kbps < 100 {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "stream.bitrate_kbps must be at least 100",
            ));
        }
        if !matches!(
            self.files.conflict_policy.as_str(),
            "rename" | "overwrite" | "skip" | "ask"
        ) {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "files.conflict_policy must be rename|overwrite|skip|ask",
            ));
        }
        if self.files.chunk_size < 1024 || self.files.chunk_size > 8 * 1024 * 1024 {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "files.chunk_size must be within 1KiB..=8MiB",
            ));
        }
        if self.clipboard.image_enabled && !self.clipboard.text_enabled {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "clipboard.image_enabled requires text_enabled",
            ));
        }
        if !matches!(
            self.network.address_family.as_str(),
            "auto" | "ipv4" | "ipv6"
        ) {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "network.address_family must be auto|ipv4|ipv6",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "er-config-test-{tag}-{}-{}",
            std::process::id(),
            crate::ids::Id128::generate().encode()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn defaults_are_valid() {
        ClientConfig::default().validate().unwrap();
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("config.json");
        let mut cfg = ClientConfig::default();
        cfg.stream.fps = 30;
        cfg.stream.bitrate_kbps = 6000;
        cfg.device_name = "MacBook Pro".to_string();
        cfg.save(&path).unwrap();
        let loaded = ClientConfig::load(&path).unwrap();
        assert_eq!(loaded, cfg);
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let dir = temp_dir("unknown");
        let path = dir.join("config.json");
        std::fs::write(&path, r#"{"stream": {"fps": 60, "bogus": 1}}"#).unwrap();
        let err = ClientConfig::load(&path).unwrap_err();
        assert_eq!(err.code, ErrorCode::ConfigInvalid);
    }

    #[test]
    fn invalid_values_are_rejected() {
        let mut cfg = ClientConfig::default();
        cfg.stream.fps = 0;
        assert!(cfg.validate().is_err());

        let mut cfg = ClientConfig::default();
        cfg.files.conflict_policy = "destroy".into();
        assert!(cfg.validate().is_err());

        let cfg = ClientConfig {
            server_url: "ftp://example.com".into(),
            ..ClientConfig::default()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn missing_file_reports_config_missing() {
        let dir = temp_dir("missing");
        let err = ClientConfig::load(dir.join("nope.json")).unwrap_err();
        assert_eq!(err.code, ErrorCode::ConfigMissing);
    }

    #[test]
    fn partial_file_uses_defaults() {
        let dir = temp_dir("partial");
        let path = dir.join("config.json");
        std::fs::write(&path, r#"{"stream": {"fps": 45}}"#).unwrap();
        let cfg = ClientConfig::load(&path).unwrap();
        assert_eq!(cfg.stream.fps, 45);
        assert_eq!(
            cfg.stream.bitrate_kbps,
            StreamConfig::default().bitrate_kbps
        );
    }
}
