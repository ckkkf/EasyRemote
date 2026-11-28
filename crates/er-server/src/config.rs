//! Server configuration: JSON file plus environment overrides.
//!
//! Precedence is defaults < file < environment. Secrets are required and must
//! be at least 16 bytes; the loader refuses short or empty secrets so a
//! misconfigured deployment fails at startup instead of running with a
//! guessable signing key.

use er_core::error::{EasyRemoteError, ErrorCode, Result};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

/// Default HTTP bind address.
pub const DEFAULT_BIND: &str = "127.0.0.1:8787";
/// Default UDP relay bind address.
pub const DEFAULT_RELAY_BIND: &str = "0.0.0.0:3479";
/// Default SQLite database location.
pub const DEFAULT_DB_PATH: &str = "data/easyremote.db";

/// Control-plane configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerConfig {
    /// HTTP listen address, e.g. "0.0.0.0:8787".
    pub bind: String,
    /// SQLite database file; ":memory:" is accepted for tests.
    pub db_path: PathBuf,
    /// HMAC key for access tokens.
    pub jwt_secret: String,
    /// HMAC key for session tickets and relay tokens.
    pub ticket_secret: String,
    /// UDP relay listen address.
    pub relay_bind: String,
    /// Externally reachable relay endpoint returned to clients. When unset the
    /// bound address is used, with wildcard hosts mapped to loopback.
    pub relay_endpoint: Option<String>,
    /// Enable the UDP relay.
    pub relay_enabled: bool,
    /// Lifetime of a session in seconds.
    pub session_ttl: u64,
    /// Lifetime of a session ticket in seconds.
    pub ticket_ttl: u64,
    /// Lifetime of an access token in seconds.
    pub access_token_ttl: u64,
    /// Lifetime of a refresh token in seconds.
    pub refresh_token_ttl: u64,
    /// Lifetime of a pairing code in seconds.
    pub pairing_ttl: u64,
    /// Require the host to approve every incoming session.
    pub require_approval: bool,
    /// Lifetime of a relay allocation in seconds.
    pub relay_allocation_ttl: u64,
    /// Relay bandwidth cap in kbit/s advertised to clients (0 = unlimited).
    pub relay_max_kbps: u32,
    /// WebSocket heartbeat period advertised to clients, milliseconds.
    pub heartbeat_ms: u64,
    /// Browser origins allowed to call the control plane. The web console is
    /// served from a different origin during development, so the default covers
    /// the Vite dev server only; production deployments should list their own
    /// origin or serve the console from the same origin.
    pub cors_origins: Vec<String>,
    /// tracing filter directive.
    pub log_level: String,
    /// Emit JSON logs.
    pub log_json: bool,
    /// Directory holding the built web console. When set, the control plane
    /// serves it at "/" so the browser console is same-origin with the API
    /// (no CORS, and the WebSocket URL is derived without guessing ports).
    pub web_dir: Option<PathBuf>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: DEFAULT_BIND.to_string(),
            db_path: PathBuf::from(DEFAULT_DB_PATH),
            jwt_secret: String::new(),
            ticket_secret: String::new(),
            relay_bind: DEFAULT_RELAY_BIND.to_string(),
            relay_endpoint: None,
            relay_enabled: true,
            session_ttl: 3600,
            ticket_ttl: 120,
            access_token_ttl: 900,
            refresh_token_ttl: 30 * 24 * 3600,
            pairing_ttl: 300,
            require_approval: true,
            relay_allocation_ttl: 1800,
            relay_max_kbps: 0,
            heartbeat_ms: 15_000,
            cors_origins: vec![
                "http://127.0.0.1:5173".to_string(),
                "http://localhost:5173".to_string(),
            ],
            log_level: "info".to_string(),
            log_json: false,
            web_dir: None,
        }
    }
}

impl ServerConfig {
    /// Load from an explicit JSON file, then apply environment overrides.
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let raw = std::fs::read_to_string(path).map_err(|err| {
            let code = if err.kind() == std::io::ErrorKind::NotFound {
                ErrorCode::ConfigMissing
            } else {
                ErrorCode::ConfigInvalid
            };
            EasyRemoteError::new(
                code,
                format!("cannot read configuration {}: {err}", path.display()),
            )
        })?;
        let mut cfg: Self = serde_json::from_str(&raw).map_err(|err| {
            EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                format!("invalid configuration {}: {err}", path.display()),
            )
        })?;
        cfg.apply_env()?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Environment overrides, prefixed with ER_SERVER_.
    pub fn apply_env(&mut self) -> Result<()> {
        if let Ok(value) = std::env::var("ER_SERVER_BIND") {
            if !value.trim().is_empty() {
                self.bind = value;
            }
        }
        if let Ok(value) = std::env::var("ER_SERVER_DB_PATH") {
            if !value.trim().is_empty() {
                self.db_path = PathBuf::from(value);
            }
        }
        if let Ok(value) = std::env::var("ER_SERVER_JWT_SECRET") {
            if !value.trim().is_empty() {
                self.jwt_secret = value;
            }
        }
        if let Ok(value) = std::env::var("ER_SERVER_TICKET_SECRET") {
            if !value.trim().is_empty() {
                self.ticket_secret = value;
            }
        }
        if let Ok(value) = std::env::var("ER_SERVER_RELAY_BIND") {
            if !value.trim().is_empty() {
                self.relay_bind = value;
            }
        }
        if let Ok(value) = std::env::var("ER_SERVER_RELAY_ENDPOINT") {
            if !value.trim().is_empty() {
                self.relay_endpoint = Some(value);
            }
        }
        if let Ok(value) = std::env::var("ER_SERVER_RELAY_ENABLED") {
            self.relay_enabled = parse_bool("ER_SERVER_RELAY_ENABLED", &value)?;
        }
        if let Ok(value) = std::env::var("ER_SERVER_SESSION_TTL") {
            self.session_ttl = parse_u64("ER_SERVER_SESSION_TTL", &value)?;
        }
        if let Ok(value) = std::env::var("ER_SERVER_TICKET_TTL") {
            self.ticket_ttl = parse_u64("ER_SERVER_TICKET_TTL", &value)?;
        }
        if let Ok(value) = std::env::var("ER_SERVER_REQUIRE_APPROVAL") {
            self.require_approval = parse_bool("ER_SERVER_REQUIRE_APPROVAL", &value)?;
        }
        if let Ok(value) = std::env::var("ER_SERVER_LOG_LEVEL") {
            if !value.trim().is_empty() {
                self.log_level = value;
            }
        }
        if let Ok(value) = std::env::var("ER_SERVER_LOG_JSON") {
            self.log_json = parse_bool("ER_SERVER_LOG_JSON", &value)?;
        }
        Ok(())
    }

    /// Validate networking and lifetime invariants.
    pub fn validate(&self) -> Result<()> {
        parse_addr("bind", &self.bind)?;
        parse_addr("relay_bind", &self.relay_bind)?;
        if self.jwt_secret.as_bytes().len() < 16 {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "jwt_secret must be at least 16 bytes",
            ));
        }
        if self.ticket_secret.as_bytes().len() < 16 {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "ticket_secret must be at least 16 bytes",
            ));
        }
        if self.jwt_secret == self.ticket_secret {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "jwt_secret and ticket_secret must differ",
            ));
        }
        if self.db_path.as_os_str().is_empty() {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "db_path must not be empty",
            ));
        }
        if !(30..=604_800).contains(&self.session_ttl) {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "session_ttl must be within 30..=604800 seconds",
            ));
        }
        if !(5..=self.session_ttl).contains(&self.ticket_ttl) {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "ticket_ttl must be within 5..=session_ttl seconds",
            ));
        }
        if !(30..=86_400).contains(&self.access_token_ttl) {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "access_token_ttl must be within 30..=86400 seconds",
            ));
        }
        if !(60..=31_536_000).contains(&self.refresh_token_ttl) {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "refresh_token_ttl must be within 60..=31536000 seconds",
            ));
        }
        if !(30..=3_600).contains(&self.pairing_ttl) {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "pairing_ttl must be within 30..=3600 seconds",
            ));
        }
        if !(1..=86_400).contains(&self.relay_allocation_ttl) {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "relay_allocation_ttl must be within 1..=86400 seconds",
            ));
        }
        if self.relay_max_kbps > 1_000_000 {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "relay_max_kbps must be at most 1000000",
            ));
        }
        if !(1_000..=120_000).contains(&self.heartbeat_ms) {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "heartbeat_ms must be within 1000..=120000",
            ));
        }
        if self.log_level.trim().is_empty() {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "log_level must not be empty",
            ));
        }
        Ok(())
    }

    /// Parsed HTTP bind address.
    pub fn bind_addr(&self) -> Result<SocketAddr> {
        parse_addr("bind", &self.bind)
    }

    /// Parsed relay bind address.
    pub fn relay_addr(&self) -> Result<SocketAddr> {
        parse_addr("relay_bind", &self.relay_bind)
    }
}

fn parse_addr(field: &str, value: &str) -> Result<SocketAddr> {
    value.parse().map_err(|err| {
        EasyRemoteError::new(
            ErrorCode::ConfigInvalid,
            format!("{field} is not a socket address"),
        )
        .with_detail(format!("{value}: {err}"))
    })
}

fn parse_bool(field: &str, value: &str) -> Result<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => Err(EasyRemoteError::new(
            ErrorCode::ConfigInvalid,
            format!("{field} must be a boolean"),
        )),
    }
}

fn parse_u64(field: &str, value: &str) -> Result<u64> {
    value.trim().parse::<u64>().map_err(|err| {
        EasyRemoteError::new(
            ErrorCode::ConfigInvalid,
            format!("{field} must be an integer"),
        )
        .with_detail(err.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    // Environment variables are process-wide; serialise tests that load config.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn temp_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "er-server-config-{tag}-{}-{}.json",
            std::process::id(),
            er_core::ids::Id128::generate().encode()
        ))
    }

    fn valid_config() -> ServerConfig {
        ServerConfig {
            jwt_secret: "test-jwt-secret-0123456789".into(),
            ticket_secret: "test-ticket-secret-0123456789".into(),
            ..ServerConfig::default()
        }
    }

    #[test]
    fn defaults_fail_without_secrets() {
        let err = ServerConfig::default().validate().unwrap_err();
        assert_eq!(err.code, ErrorCode::ConfigInvalid);
        assert_eq!(valid_config().validate().unwrap(), ());
    }

    #[test]
    fn secret_lengths_are_enforced() {
        let mut cfg = valid_config();
        cfg.jwt_secret = "short".into();
        assert!(cfg.validate().is_err());
        let mut cfg = valid_config();
        cfg.ticket_secret = cfg.jwt_secret.clone();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn lifetime_windows_are_enforced() {
        let mut cfg = valid_config();
        cfg.ticket_ttl = cfg.session_ttl + 1;
        assert!(cfg.validate().is_err());
        let mut cfg = valid_config();
        cfg.session_ttl = 1;
        assert!(cfg.validate().is_err());
        let mut cfg = valid_config();
        cfg.relay_allocation_ttl = 0;
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn file_roundtrip_and_partial_defaults() {
        let _guard = ENV_LOCK.lock().unwrap();
        let path = temp_path("roundtrip");
        let cfg = valid_config();
        std::fs::write(&path, serde_json::to_string_pretty(&cfg).unwrap()).unwrap();
        let loaded = ServerConfig::load(&path).unwrap();
        assert_eq!(loaded, cfg);
        std::fs::remove_file(&path).unwrap();

        let partial = temp_path("partial");
        std::fs::write(&partial, r#"{"session_ttl": 600}"#).unwrap();
        let err = ServerConfig::load(&partial).unwrap_err();
        assert_eq!(err.code, ErrorCode::ConfigInvalid, "secrets still required");
        std::fs::remove_file(&partial).unwrap();
    }

    #[test]
    fn unknown_fields_and_bad_json_are_rejected() {
        let _guard = ENV_LOCK.lock().unwrap();
        let path = temp_path("unknown");
        std::fs::write(&path, r#"{"nope": 1}"#).unwrap();
        assert_eq!(
            ServerConfig::load(&path).unwrap_err().code,
            ErrorCode::ConfigInvalid
        );
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn missing_file_reports_config_missing() {
        let _guard = ENV_LOCK.lock().unwrap();
        let err = ServerConfig::load(temp_path("missing")).unwrap_err();
        assert_eq!(err.code, ErrorCode::ConfigMissing);
    }

    #[test]
    fn env_overrides_file() {
        let _guard = ENV_LOCK.lock().unwrap();
        let path = temp_path("env");
        std::fs::write(&path, serde_json::to_string(&valid_config()).unwrap()).unwrap();
        std::env::set_var("ER_SERVER_SESSION_TTL", "777");
        std::env::set_var("ER_SERVER_REQUIRE_APPROVAL", "false");
        let loaded = ServerConfig::load(&path).unwrap();
        std::env::remove_var("ER_SERVER_SESSION_TTL");
        std::env::remove_var("ER_SERVER_REQUIRE_APPROVAL");
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded.session_ttl, 777);
        assert!(!loaded.require_approval);
    }
}
