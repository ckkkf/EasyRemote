//! 运营后台鉴权域（P10-T1）。
//!
//! 与用户域、设备域**完全隔离**：
//!
//! * 独立密钥（`admin_secret`），不复用 `ticket_secret` / `jwt_secret`；
//! * 独立 TTL（默认 30 分钟），没有刷新令牌——过期就重新用引导令牌换；
//! * 独立令牌前缀 `ad1.`，用户令牌拿到 `/admin/*` 一定验不过。
//!
//! 引导令牌（`admin_bootstrap_token`）是运维手里的初始凭证，只用于换短命令牌；
//! 留空即关闭整个后台。

use crate::config::ServerConfig;
use crate::util::{b64url_decode, b64url_encode, constant_time_eq, hmac_sha256, now_ms};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use serde::{Deserialize, Serialize};

const PREFIX: &str = "ad1";

/// admin 令牌载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminClaims {
    /// 操作者标识（审计里记这个）。
    pub sub: String,
    pub issued_at: i64,
    pub expires_at: i64,
}

impl AdminClaims {
    fn signing_message(&self) -> String {
        format!("admin|{}|{}|{}", self.sub, self.issued_at, self.expires_at)
    }
}

fn signing_key(config: &ServerConfig) -> Vec<u8> {
    if config.admin_secret.trim().is_empty() {
        // 没配就派生一个：仍然与用户域不同，但生产必须显式配置。
        format!("dev-only-admin:{}", config.ticket_secret).into_bytes()
    } else {
        config.admin_secret.clone().into_bytes()
    }
}

/// 用引导令牌换一枚短命 admin 令牌。
pub fn issue(config: &ServerConfig, subject: &str) -> Result<String> {
    if config.admin_bootstrap_token.trim().is_empty() {
        return Err(EasyRemoteError::new(
            ErrorCode::AuthForbidden,
            "the admin console is disabled",
        ));
    }
    let now = now_ms();
    let claims = AdminClaims {
        sub: subject.to_string(),
        issued_at: now,
        expires_at: now + (config.admin_token_ttl_secs.max(60) as i64) * 1000,
    };
    let payload = serde_json::to_vec(&claims).map_err(|err| {
        EasyRemoteError::new(ErrorCode::InternalError, "cannot encode admin claims")
            .with_detail(err.to_string())
    })?;
    let signature = hmac_sha256(&signing_key(config), claims.signing_message().as_bytes());
    Ok(format!(
        "{PREFIX}.{}.{}",
        b64url_encode(&payload),
        b64url_encode(&signature)
    ))
}

/// 校验 admin 令牌。
pub fn verify(config: &ServerConfig, raw: &str) -> Result<AdminClaims> {
    let invalid = || EasyRemoteError::new(ErrorCode::AuthForbidden, "admin token is invalid");
    let mut parts = raw.split('.');
    let (prefix, payload_b64, signature_b64) =
        match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(prefix), Some(payload), Some(signature), None) => (prefix, payload, signature),
            _ => return Err(invalid()),
        };
    if prefix != PREFIX {
        return Err(invalid());
    }
    let payload = b64url_decode(payload_b64).map_err(|_| invalid())?;
    let signature = b64url_decode(signature_b64).map_err(|_| invalid())?;
    let claims: AdminClaims = serde_json::from_slice(&payload).map_err(|_| invalid())?;
    let expected = hmac_sha256(&signing_key(config), claims.signing_message().as_bytes());
    if !constant_time_eq(&expected, &signature) {
        return Err(invalid());
    }
    if now_ms() >= claims.expires_at {
        return Err(EasyRemoteError::new(
            ErrorCode::AuthTokenExpired,
            "admin token has expired",
        ));
    }
    Ok(claims)
}

/// 引导令牌比对（常量时间）。
pub fn bootstrap_matches(config: &ServerConfig, presented: &str) -> bool {
    let expected = config.admin_bootstrap_token.trim();
    !expected.is_empty() && constant_time_eq(expected.as_bytes(), presented.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> ServerConfig {
        ServerConfig {
            jwt_secret: "unit-jwt-secret-0123456789".into(),
            ticket_secret: "unit-ticket-secret-0123456789".into(),
            admin_bootstrap_token: "bootstrap-token".into(),
            admin_secret: "unit-admin-secret-0123456789".into(),
            relay_enabled: false,
            ..ServerConfig::default()
        }
    }

    #[test]
    fn an_admin_token_round_trips() {
        let config = config();
        let token = issue(&config, "ops-1").expect("issue");
        assert!(token.starts_with("ad1."));
        let claims = verify(&config, &token).expect("verify");
        assert_eq!(claims.sub, "ops-1");
        assert!(claims.expires_at > claims.issued_at);
    }

    #[test]
    fn a_user_domain_secret_cannot_forge_admin_tokens() {
        let config = config();
        let token = issue(&config, "ops-1").expect("issue");
        let mut other = config.clone();
        other.admin_secret = "different-secret".into();
        assert!(verify(&other, &token).is_err());
    }

    #[test]
    fn the_console_is_disabled_without_a_bootstrap_token() {
        let mut config = config();
        config.admin_bootstrap_token.clear();
        assert!(issue(&config, "ops-1").is_err());
        assert!(!bootstrap_matches(&config, "anything"));
    }
}
