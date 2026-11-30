//! Configuration file generation for the bundled Sunshine.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Ports Sunshine derives from its single `port` option.
///
/// Verified against Sunshine 2026.914 on macOS: with `port = 57989` it listens on
/// 57984 (HTTPS control), 57989 (HTTP), 57990 (web UI) and 58010 (RTSP).
pub const PORT_BLOCK: PortBlock = PortBlock {
    https_offset: -5,
    http_offset: 0,
    web_ui_offset: 1,
    rtsp_offset: 21,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortBlock {
    pub https_offset: i32,
    pub http_offset: i32,
    pub web_ui_offset: i32,
    pub rtsp_offset: i32,
}

impl PortBlock {
    pub fn https(&self, base: u16) -> u16 {
        (base as i32 + self.https_offset) as u16
    }
    pub fn http(&self, base: u16) -> u16 {
        (base as i32 + self.http_offset) as u16
    }
    pub fn web_ui(&self, base: u16) -> u16 {
        (base as i32 + self.web_ui_offset) as u16
    }
    pub fn rtsp(&self, base: u16) -> u16 {
        (base as i32 + self.rtsp_offset) as u16
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SunshineError {
    #[error(
        "bundled sunshine binary not found; looked in {0:?}. Build it with scripts/build_sunshine.sh \
         (third_party/Sunshine) and reinstall — EasyRemote does not use a system-wide Sunshine"
    )]
    BinaryNotFound(Vec<String>),
    #[error("sunshine port {0} is already in use")]
    PortConflict(u16),
    #[error("sunshine failed to stay up after {0} restart attempts")]
    RestartExhausted(u32),
    #[error("sunshine failed to start: {0}")]
    SpawnFailed(String),
    #[error("sunshine did not answer on its web UI within {0:?}")]
    StartupTimeout(Duration),
    #[error("sunshine exited during start-up: {0}")]
    ExitedEarly(String),
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),
    #[error("sunshine web API error: {0}")]
    Api(String),
}

/// Everything we need to run Sunshine for one host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SunshineConfig {
    /// Explicit binary path; `None` means "discover".
    pub binary: Option<PathBuf>,
    /// Directory holding the generated config, certificate and state.
    pub work_dir: PathBuf,
    /// Name shown in the client's app list.
    pub sunshine_name: String,
    /// Base port. Sunshine derives the rest of the block from it; 47989 collides
    /// with a Sunshine the user may already have installed, so EasyRemote picks
    /// its own (default 57989).
    pub base_port: u16,
    /// Web UI credentials (also used by the pairing API).
    pub username: String,
    pub password: String,
    /// Preferred encoder, e.g. "videotoolbox", "nvenc", "software".
    pub encoder: String,
    /// Bind address for the web UI; loopback by default because the control
    /// plane and the client reach Sunshine over the tunnel/virtual network.
    pub address: String,
    /// How long to wait for the web UI to answer.
    pub startup_timeout_ms: u64,
    /// 配对 PIN（P6-T4）：有值时启动时通过 stdin 喂给 Sunshine（配置里加 `flags = 0`
    /// 开启 PIN_STDIN），PIN 由我方生成并已在服务端登记。
    pub pin: Option<String>,
    /// Extra `key = value` lines appended verbatim.
    pub extra: Vec<String>,
}

impl Default for SunshineConfig {
    fn default() -> Self {
        Self {
            binary: None,
            work_dir: PathBuf::from("sunshine"),
            sunshine_name: "EasyRemote Host".to_string(),
            base_port: 57_989,
            username: "easyremote".to_string(),
            password: String::new(),
            encoder: String::new(),
            address: "127.0.0.1".to_string(),
            startup_timeout_ms: 20_000,
            pin: None,
            extra: Vec::new(),
        }
    }
}

impl SunshineConfig {
    pub fn config_path(&self) -> PathBuf {
        self.work_dir.join("sunshine.conf")
    }
    pub fn cert_path(&self) -> PathBuf {
        self.work_dir.join("cert.pem")
    }
    pub fn key_path(&self) -> PathBuf {
        self.work_dir.join("pkey.pem")
    }
    pub fn state_path(&self) -> PathBuf {
        self.work_dir.join("state.json")
    }

    /// Web UI URL, which is also the pairing API root.
    pub fn web_url(&self) -> String {
        format!(
            "https://{}:{}/",
            self.address,
            PORT_BLOCK.web_ui(self.base_port)
        )
    }

    pub fn validate(&self) -> Result<(), SunshineError> {
        if self.username.trim().is_empty() {
            return Err(SunshineError::InvalidConfig(
                "username must not be empty".into(),
            ));
        }
        if self.password.len() < 8 {
            return Err(SunshineError::InvalidConfig(
                "password must be at least 8 characters".into(),
            ));
        }
        // The whole block has to stay inside the valid port range.
        if self.base_port < 1024 || self.base_port > 65_000 {
            return Err(SunshineError::InvalidConfig(format!(
                "base_port {} is out of range",
                self.base_port
            )));
        }
        Ok(())
    }

    /// Render the `sunshine.conf` contents.
    pub fn render(&self) -> String {
        let mut lines = vec![
            format!("sunshine_name = {}", self.sunshine_name),
            format!("port = {}", self.base_port),
            format!("address = {}", self.address),
            format!("pkey = {}", self.key_path().display()),
            format!("cert = {}", self.cert_path().display()),
            format!("file_state = {}", self.state_path().display()),
            // Without this Sunshine looks for apps.json in its own appdata dir
            // and every launch fails with "Couldn't find app with ID [1]".
            format!("file_apps = {}", self.apps_path().display()),
            // Credentials belong in the file, not on the command line: Sunshine
            // treats "--creds" as a one-shot "set the password and exit".
            format!("username = {}", self.username),
            format!("password = {}", self.password),
            "min_log_level = info".to_string(),
            "upnp = off".to_string(),
            // P6-T3：Web UI 只允许 loopback 访问。写 wan 等于把管理界面挂到公网，
            // 上游默认值不是这个，是我们早期图省事写错的。
            "origin_web_ui_allowed = pc".to_string(),
        ];
        if !self.encoder.is_empty() {
            lines.push(format!("encoder = {}", self.encoder));
        }
        // P6-T4：PIN 由我方生成并通过 stdin 喂给 Sunshine（feature flag '0' = PIN_STDIN）。
        if self.pin.is_some() {
            lines.push("flags = 0".to_string());
        }
        lines.extend(self.extra.iter().cloned());
        lines.join("\n") + "\n"
    }

    /// Path of the app list Sunshine reads next to its config.
    pub fn apps_path(&self) -> PathBuf {
        self.work_dir.join("apps.json")
    }

    /// Write the app list. Without it Sunshine has no launchable app and every
    /// /launch answers "Couldn't find app with ID [1]".
    pub fn write_apps(&self) -> Result<PathBuf, SunshineError> {
        let path = self.apps_path();
        if path.exists() {
            return Ok(path);
        }
        let apps = serde_json::json!({
            "env": {},
            "apps": [{
                "name": "Desktop",
                "image-path": "desktop.png",
                "auto-detach": "true",
                "wait-all": "true",
                "cmd": "",
                "exclude-global-prep-cmd": "false",
                "elevated": "false",
                "exit-timeout": "0"
            }]
        });
        let rendered = serde_json::to_string_pretty(&apps).map_err(|e| {
            SunshineError::InvalidConfig(format!("cannot serialise apps.json: {e}"))
        })?;
        std::fs::write(&path, rendered)
            .map_err(|e| SunshineError::InvalidConfig(format!("cannot write apps.json: {e}")))?;
        Ok(path)
    }

    /// Write the config file, creating the work directory.
    pub fn write(&self) -> Result<PathBuf, SunshineError> {
        self.validate()?;
        std::fs::create_dir_all(&self.work_dir)
            .map_err(|e| SunshineError::InvalidConfig(format!("cannot create work dir: {e}")))?;
        self.write_apps()?;
        let path = self.config_path();
        std::fs::write(&path, self.render())
            .map_err(|e| SunshineError::InvalidConfig(format!("cannot write config: {e}")))?;
        // The file holds the web password.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(path)
    }
}

/// Candidate binary names per platform.
pub fn binary_names() -> &'static [&'static str] {
    if cfg!(windows) {
        &["sunshine.exe", "sunshine"]
    } else {
        &["sunshine"]
    }
}

/// 构建产物目录（相对仓库根）：`scripts/build_sunshine.sh` 把二进制放这里。
pub const BUNDLED_DIR: &str = "build/sunshine";

/// 定位**我们自己构建**的 Sunshine（P6-T2）。
///
/// 只认构建产物：`build/sunshine/` 或 macOS 的 `Sunshine.app/Contents/MacOS/`。
/// 不再搜索 `/usr/local/bin`、`/opt/homebrew/bin` 之类的系统路径——用系统里的
/// Sunshine 意味着版本、补丁、配置全都不受控（G25）。
pub fn bundled_binary(explicit: Option<&Path>) -> Result<PathBuf, SunshineError> {
    if let Some(path) = explicit {
        if is_executable(path) {
            return Ok(path.to_path_buf());
        }
        return Err(SunshineError::BinaryNotFound(vec![path
            .display()
            .to_string()]));
    }
    let mut candidates = Vec::new();
    if let Ok(overridden) = std::env::var("ER_SUNSHINE_BUNDLE") {
        candidates.push(overridden);
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
        .unwrap_or_default();
    let bundle = root.join(BUNDLED_DIR);
    for name in binary_names() {
        candidates.push(bundle.join(name).display().to_string());
    }
    for name in binary_names() {
        candidates.push(
            bundle
                .join("Sunshine.app/Contents/MacOS")
                .join(name)
                .display()
                .to_string(),
        );
    }
    for candidate in &candidates {
        let path = PathBuf::from(candidate);
        if is_executable(&path) {
            return Ok(path);
        }
    }
    Err(SunshineError::BinaryNotFound(candidates))
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> SunshineConfig {
        SunshineConfig {
            password: "host-password-123".to_string(),
            work_dir: std::env::temp_dir().join("er-sunshine-test"),
            ..Default::default()
        }
    }

    #[test]
    fn web_ui_is_loopback_only_and_pin_enables_stdin() {
        let mut cfg = config();
        cfg.pin = Some("1234".to_string());
        let rendered = cfg.render();
        assert!(
            rendered.contains("origin_web_ui_allowed = pc"),
            "{rendered}"
        );
        assert!(!rendered.contains("origin_web_ui_allowed = wan"));
        assert!(rendered.contains("upnp = off"));
        assert!(
            rendered.contains("flags = 0"),
            "PIN_STDIN flag missing: {rendered}"
        );

        cfg.pin = None;
        assert!(!cfg.render().contains("flags = 0"));
    }

    #[test]
    fn defaults_need_a_password() {
        let mut cfg = SunshineConfig::default();
        assert!(cfg.validate().is_err());
        cfg.password = "long-enough-password".into();
        cfg.validate().unwrap();
    }

    #[test]
    fn port_block_matches_the_observed_sunshine_behaviour() {
        // Verified on Sunshine 2026.914: base 57989 -> 57984/57989/57990/58010.
        assert_eq!(PORT_BLOCK.https(57_989), 57_984);
        assert_eq!(PORT_BLOCK.http(57_989), 57_989);
        assert_eq!(PORT_BLOCK.web_ui(57_989), 57_990);
        assert_eq!(PORT_BLOCK.rtsp(57_989), 58_010);
        // The default block of a stock Sunshine install, for contrast.
        assert_eq!(PORT_BLOCK.rtsp(47_989), 48_010);
    }

    #[test]
    fn render_contains_everything_we_own() {
        let cfg = config();
        let text = cfg.render();
        assert!(text.contains(&format!("port = {}", cfg.base_port)));
        assert!(text.contains("sunshine_name = EasyRemote Host"));
        assert!(text.contains("pkey = "));
        assert!(text.contains("cert = "));
        assert!(text.contains("file_state = "));
        assert!(text.contains("upnp = off"));
    }

    #[test]
    fn encoder_line_is_optional() {
        let mut cfg = config();
        assert!(!cfg.render().contains("encoder ="));
        cfg.encoder = "videotoolbox".into();
        assert!(cfg.render().contains("encoder = videotoolbox"));
    }

    #[test]
    fn extra_lines_are_appended_verbatim() {
        let mut cfg = config();
        cfg.extra = vec!["fps = 60".into(), "qp = 22".into()];
        let text = cfg.render();
        assert!(text.contains("fps = 60"));
        assert!(text.contains("qp = 22"));
    }

    #[test]
    fn write_creates_a_private_file() {
        let dir = std::env::temp_dir().join(format!(
            "er-sunshine-{}",
            er_core::ids::Id128::generate().encode()
        ));
        let mut cfg = config();
        cfg.work_dir = dir.clone();
        let path = cfg.write().unwrap();
        assert!(path.exists());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("sunshine_name"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "the config holds the web password");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn invalid_values_are_rejected() {
        let mut cfg = config();
        cfg.username = "  ".into();
        assert!(cfg.validate().is_err());
        let mut cfg = config();
        cfg.base_port = 80;
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn missing_binary_is_typed() {
        let err = bundled_binary(Some(Path::new("/nope/sunshine"))).unwrap_err();
        assert!(matches!(err, SunshineError::BinaryNotFound(_)));
    }

    #[cfg(unix)]
    #[test]
    fn locates_an_executable() {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "er-sunshine-bin-{}",
            er_core::ids::Id128::generate().encode()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sunshine");
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(b"#!/bin/sh\nexit 0\n").unwrap();
        drop(file);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(bundled_binary(Some(&path)).unwrap(), path);
        std::fs::remove_dir_all(&dir).ok();
    }
}
