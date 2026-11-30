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
/// 本地开发默认库（对应 `deploy/docker-compose.dev.yml`）。生产必须显式配置。
pub const DEFAULT_DATABASE_URL: &str =
    "postgres://easyremote:easyremote@127.0.0.1:55432/easyremote";
/// 本地开发默认 Redis（对应 dev compose 的 56379）。生产必须显式配置。
pub const DEFAULT_REDIS_URL: &str = "redis://127.0.0.1:56379";

/// Control-plane configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerConfig {
    /// HTTP listen address, e.g. "0.0.0.0:8787".
    pub bind: String,
    /// Postgres 连接串（`postgres://user:pass@host:port/db`）。
    pub database_url: String,
    /// Redis 连接串（presence / 扇出 / 限流 / 一次性令牌）。
    pub redis_url: String,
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
    /// 运营后台的引导令牌（P10-T1）：换短命 admin 令牌用；留空表示关闭后台。
    pub admin_bootstrap_token: String,
    /// admin 令牌签名密钥（与用户域、数据通道都不同）。
    pub admin_secret: String,
    /// admin 令牌 TTL（秒，默认 30 分钟）。
    pub admin_token_ttl_secs: u64,
    /// 内部运维令牌（P5-T5）：网格控制器用它拉取「待移出网络」的设备清单。
    /// 留空表示关闭该接口。
    pub internal_token: String,
    /// 网络密钥的封装主密钥（P5-T1）；留空时由 ticket_secret 派生，**生产必须显式配置**。
    pub network_master_key: String,
    /// EasyTier 网络的 MTU（P5-T4）。
    pub mesh_mtu: u16,
    /// 数据通道端口（被控端在虚拟 IP 上监听，P9-T1）。
    pub data_port: u16,
    /// 数据通道令牌的 TTL 上限（毫秒，P9-T2）。
    pub data_token_ttl_ms: u64,
    /// 单文件上限（字节，P9-T6，默认 16 GiB）。
    pub max_file_bytes: u64,
    /// 剪贴板单次上限（字节，P9-T5，默认 512 KiB）。
    pub max_clipboard_bytes: u64,
    /// 单会话并发传输上限（P9-T6）。
    pub max_concurrent_transfers: u8,
    /// EasyTier 网络名（下发给客户端入网配置，P4-T6）。
    // 注意：**没有** `easytier_network_name` 这个配置项。
    // 网络名是按账号派生的（`network::network_name(user_id)` = `er-` + id 的 sha256 前 12 位），
    // 这样每个账号天然隔离。曾经有过一个同名字段，但从没被读过——配了不生效比没有更糟，已删。
    /// EasyTier 接入点列表（relay / 公共节点）。
    pub easytier_peers: Vec<String>,
    /// GameStream 端口（下发给主控端的建连参数，P4-T5）。
    pub gamestream_port: u16,
    /// 无人值守开关在 Redis 里的键名（P10-T2）；不同环境可用不同名字。
    pub unattended_switch: String,
    /// 是否允许开启无人值守（P3-T6）；运营可一键全关，关闭后策略回落 approval。
    pub unattended_allowed: bool,
    /// 设备码查询的限流上限（每分钟，按账号）。
    pub device_code_lookup_limit: u32,
    /// 服务端要求的最低客户端版本（P2-T9）；低于它返回 426。
    pub min_client_version: String,
    /// 下发给客户端的证书 pin（P2-T8），空表示不强制。
    pub tls_pins: Vec<String>,
    /// 客户端升级入口。
    pub update_url: Option<String>,
    /// 设备请求是否必须带 HMAC 签名（P2-T6，灰度开关）。
    ///
    /// **作用范围**：只对**设备令牌**（`er-hostd` / `er-agent` 这类被控端进程）生效——
    /// 中间件里这段判断在 `token.starts_with(DEVICE_TOKEN_PREFIX)` 分支内。
    /// 用**用户令牌**的客户端（Flutter 主控端、Web 控制台）不受影响。
    ///
    /// **客户端已经会签了**（`er-control-client` 的 `set_signing_key` + 每请求带
    /// `X-ER-Signature`），整条链有真进程联调用例 `signature_wire.rs` 兜底。
    ///
    /// **打开之前还要确认一件事**：库里 `devices.signing_key` 为 NULL 的设备
    /// 签不了——那是 P2-T6 迁移之前注册的。这些设备会拿到 ER-1011，需要重新注册。
    /// 想稳妥就先只对新注册设备强制（灰度），或先把老设备清一遍。
    pub require_signature: bool,
    /// 设备令牌是否必须与注册时登记的指纹一致（P2-T7）。
    pub require_fingerprint: bool,
    /// 注册/登录是否强制图形验证码（测试与内网调试可关）。
    pub captcha_required: bool,
    /// 每个 IP 每分钟最多下发多少张验证码。
    pub captcha_rate_limit: u32,
    /// 登录尝试的窗口上限（按账号与 IP 各记一次）。
    pub login_rate_limit: u32,
    /// 登录限流窗口（秒）。
    pub login_rate_window_secs: u64,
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
            database_url: DEFAULT_DATABASE_URL.to_string(),
            redis_url: DEFAULT_REDIS_URL.to_string(),
            jwt_secret: String::new(),
            ticket_secret: String::new(),
            relay_bind: DEFAULT_RELAY_BIND.to_string(),
            relay_endpoint: None,
            // P5-T7：自研 UDP 中继是 legacy，产品路径由 EasyTier relay 承担，默认关闭。
            relay_enabled: false,
            session_ttl: 3600,
            ticket_ttl: 120,
            access_token_ttl: 900,
            refresh_token_ttl: 30 * 24 * 3600,
            pairing_ttl: 300,
            require_approval: true,
            admin_bootstrap_token: String::new(),
            admin_secret: String::new(),
            admin_token_ttl_secs: 1_800,
            internal_token: String::new(),
            network_master_key: String::new(),
            mesh_mtu: 1380,
            data_port: 47_800,
            data_token_ttl_ms: 600_000,
            max_file_bytes: 16 * 1024 * 1024 * 1024,
            max_clipboard_bytes: 512 * 1024,
            max_concurrent_transfers: 2,
            easytier_peers: Vec::new(),
            gamestream_port: 47989,
            unattended_switch: "unattended_allowed".into(),
            unattended_allowed: true,
            device_code_lookup_limit: 20,
            min_client_version: "0.1.0".into(),
            tls_pins: Vec::new(),
            update_url: None,
            require_signature: false,
            require_fingerprint: false,
            captcha_required: true,
            captcha_rate_limit: 20,
            login_rate_limit: 10,
            login_rate_window_secs: 60,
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
        if let Ok(value) = std::env::var("ER_SERVER_REDIS_URL") {
            if !value.trim().is_empty() {
                self.redis_url = value;
            }
        }
        if let Ok(value) = std::env::var("ER_SERVER_DATABASE_URL") {
            if !value.trim().is_empty() {
                self.database_url = value;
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

    /// 校验配置。按「地址 → 密钥 → 连接串 → 时长 → 限额」五组走，
    /// 每组一个函数：改哪一类规则就只看那一个函数（R3：单函数 ≤80 行）。
    pub fn validate(&self) -> Result<()> {
        self.validate_addresses()?;
        self.validate_secrets()?;
        self.validate_urls()?;
        self.validate_durations()?;
        self.validate_limits()?;
        Ok(())
    }

    /// 监听地址必须能解析成 SocketAddr。
    fn validate_addresses(&self) -> Result<()> {
        parse_addr("bind", &self.bind)?;
        parse_addr("relay_bind", &self.relay_bind)?;
        Ok(())
    }

    /// 两个密钥都要够长且互不相同——共用一把密钥等于把用户令牌和设备票据混为一谈。
    fn validate_secrets(&self) -> Result<()> {
        if self.jwt_secret.len() < 16 {
            return Err(invalid("jwt_secret must be at least 16 bytes"));
        }
        if self.ticket_secret.len() < 16 {
            return Err(invalid("ticket_secret must be at least 16 bytes"));
        }
        if self.jwt_secret == self.ticket_secret {
            return Err(invalid("jwt_secret and ticket_secret must differ"));
        }
        // 网络主密钥可以为空（开发/测试会从 ticket_secret 派生），
        // 但一旦配了就必须够长——它保护的是每个账号的虚拟网络密钥。
        if !self.network_master_key.trim().is_empty() && self.network_master_key.len() < 16 {
            return Err(invalid(
                "network_master_key must be at least 16 bytes when set",
            ));
        }
        Ok(())
    }

    /// 连接串的 scheme 校验（口令强度不在这里管，那是运维的事）。
    fn validate_urls(&self) -> Result<()> {
        if !self.database_url.starts_with("postgres://")
            && !self.database_url.starts_with("postgresql://")
        {
            return Err(invalid(
                "database_url must start with postgres:// or postgresql://",
            ));
        }
        if !self.redis_url.starts_with("redis://") && !self.redis_url.starts_with("rediss://") {
            return Err(invalid("redis_url must start with redis:// or rediss://"));
        }
        Ok(())
    }

    /// 各类时长必须落在合理区间；票据不能比会话活得久。
    fn validate_durations(&self) -> Result<()> {
        if !(30..=604_800).contains(&self.session_ttl) {
            return Err(invalid("session_ttl must be within 30..=604800 seconds"));
        }
        if !(5..=self.session_ttl).contains(&self.ticket_ttl) {
            return Err(invalid("ticket_ttl must be within 5..=session_ttl seconds"));
        }
        if !(30..=86_400).contains(&self.access_token_ttl) {
            return Err(invalid(
                "access_token_ttl must be within 30..=86400 seconds",
            ));
        }
        if !(60..=31_536_000).contains(&self.refresh_token_ttl) {
            return Err(invalid(
                "refresh_token_ttl must be within 60..=31536000 seconds",
            ));
        }
        if !(30..=3_600).contains(&self.pairing_ttl) {
            return Err(invalid("pairing_ttl must be within 30..=3600 seconds"));
        }
        if !(1..=86_400).contains(&self.relay_allocation_ttl) {
            return Err(invalid(
                "relay_allocation_ttl must be within 1..=86400 seconds",
            ));
        }
        Ok(())
    }

    /// 限额与版本门禁：这些值直接决定资源上限，写错就是被打穿或自己被卡死。
    fn validate_limits(&self) -> Result<()> {
        if self.relay_max_kbps > 1_000_000 {
            return Err(invalid("relay_max_kbps must be at most 1000000"));
        }
        if !(1_000..=120_000).contains(&self.heartbeat_ms) {
            return Err(invalid("heartbeat_ms must be within 1000..=120000"));
        }
        if crate::util::parse_version(&self.min_client_version).is_none() {
            return Err(invalid("min_client_version must look like x.y.z"));
        }
        if self.captcha_rate_limit == 0 {
            return Err(invalid("captcha_rate_limit must be greater than zero"));
        }
        if self.login_rate_limit == 0 {
            return Err(invalid("login_rate_limit must be greater than zero"));
        }
        if !(1..=3600).contains(&self.login_rate_window_secs) {
            return Err(invalid("login_rate_window_secs must be within 1..=3600"));
        }
        if self.log_level.trim().is_empty() {
            return Err(invalid("log_level must not be empty"));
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

/// 配置校验失败的统一构造：只报「哪个规则不满足」，不回显配置值（R5）。
fn invalid(message: &str) -> EasyRemoteError {
    EasyRemoteError::new(ErrorCode::ConfigInvalid, message)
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

    /// 部署示例里出现的每个键，都必须是 `ServerConfig` 的真实字段。
    ///
    /// 为什么值得钉：serde 默认**忽略未知字段**，所以示例里写错一个键名
    /// （比如 `require_signatures` 多一个 s）不会报错——用户照着改，改的那项
    /// 静默不生效，然后花半天查「为什么签名没强制」。
    ///
    /// 反过来也顺带说明：示例**不必**列全所有字段（缺的走默认值），
    /// 但不能出现不存在的字段。
    #[test]
    fn the_deployment_example_only_uses_real_config_keys() {
        let example = include_str!("../../../deploy/server.example.json");
        let parsed: serde_json::Value =
            serde_json::from_str(example).expect("deploy/server.example.json 必须是合法 JSON");
        let example_keys: Vec<&String> =
            parsed.as_object().expect("示例必须是对象").keys().collect();

        // 用 default() 序列化出来的键集合当作「真实字段」的唯一事实。
        let default = serde_json::to_value(ServerConfig::default()).expect("serialise default");
        let real_keys: Vec<&String> = default
            .as_object()
            .expect("default 必须是对象")
            .keys()
            .collect();

        let unknown: Vec<&&String> = example_keys
            .iter()
            .filter(|key| !real_keys.contains(key))
            .collect();
        assert!(
            unknown.is_empty(),
            "deploy/server.example.json 里有不存在的配置键（serde 会静默忽略）：{unknown:?}"
        );
    }

    /// 示例本身必须能通过校验（用户拿它起步，不该第一步就撞配置错误）。
    #[test]
    fn the_deployment_example_passes_validation() {
        let example = include_str!("../../../deploy/server.example.json");
        let config: ServerConfig =
            serde_json::from_str(example).expect("示例必须能被解析成 ServerConfig");
        config.validate().expect("部署示例必须能通过校验");
    }
}
