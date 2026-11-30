//! 账号虚拟网络：生成、加解密、轮换（P5-T1/T2）。
//!
//! 一个账号一个网络：网名 `er-<hash>`、密钥 32 字节随机、网段 `10.144.<seg>.0/24`。
//! 密钥**只以密文入库**：用配置里的主密钥（`network_master_key`）做 AEAD 封装，
//! 明文只在 bootstrap 响应里出现一次（客户端自己存）。
//!
//! 轮换（T2）：换密钥、版本 +1、踢掉该账号所有在线设备，让它们重新 bootstrap。

use crate::config::ServerConfig;
use crate::db::{self, NetworkRecord};
use crate::state::AppState;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::UserId;
use er_crypto::record::{RecordReceiver, RecordSender};
use er_crypto::SymmetricKey;

/// 封装网络密钥时用的 AEAD 前缀（区分用途，避免跨协议重放）。
const SECRET_PREFIX: [u8; 4] = *b"ern1";

/// 主密钥：配置优先；缺省时由 `ticket_secret` 派生。
///
/// **派生只是让开发/测试跑得起来**，生产必须显式配 `network_master_key`，原因有二：
/// 1. 密钥分离：网络密钥不该和会话票据共用同一份材料；
/// 2. **轮换耦合**：派生模式下换 `ticket_secret` 会让所有账号的网络密文再也解不开，
///    表现为「所有设备连不上虚拟网」。`a_derived_master_key_couples_to_the_ticket_secret`
///    这条用例就是把这个后果钉下来的。
fn master_key(config: &ServerConfig) -> SymmetricKey {
    let material = if config.network_master_key.trim().is_empty() {
        format!("dev-only-network-master:{}", config.ticket_secret)
    } else {
        config.network_master_key.clone()
    };
    let digest = crate::util::sha256_hex(material.as_bytes());
    let mut bytes = [0u8; 32];
    let raw = hex::decode(&digest).unwrap_or_default();
    bytes.copy_from_slice(&raw[..32]);
    SymmetricKey(bytes)
}

fn encrypt(config: &ServerConfig, plaintext: &str) -> Result<String> {
    let mut sender = RecordSender::new(&master_key(config), SECRET_PREFIX);
    let sealed = sender.seal(plaintext.as_bytes()).map_err(|err| {
        EasyRemoteError::new(ErrorCode::InternalStorage, "cannot seal the network secret")
            .with_detail(err.to_string())
    })?;
    Ok(hex::encode(sealed))
}

fn decrypt(config: &ServerConfig, ciphertext: &str) -> Result<String> {
    let raw = hex::decode(ciphertext).map_err(|_| {
        EasyRemoteError::new(ErrorCode::InternalStorage, "network secret is corrupted")
    })?;
    let mut receiver = RecordReceiver::new(&master_key(config), SECRET_PREFIX);
    let opened = receiver.open(&raw).map_err(|err| {
        EasyRemoteError::new(ErrorCode::InternalStorage, "cannot open the network secret")
            .with_detail(err.to_string())
    })?;
    String::from_utf8(opened).map_err(|_| {
        EasyRemoteError::new(ErrorCode::InternalStorage, "network secret is not utf-8")
    })
}

/// 网络名：`er-` + user id 的 sha256 前 12 位（稳定、不含账号信息）。
fn network_name(user_id: UserId) -> String {
    let digest = crate::util::sha256_hex(user_id.to_string().as_bytes());
    format!("er-{}", &digest[..12])
}

fn random_secret() -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(crate::util::random_bytes(32))
}

/// 保证账号有网络；没有就建一个（幂等，可并发调用）。
pub async fn ensure_network(state: &AppState, user_id: UserId) -> Result<NetworkRecord> {
    if let Some(record) = db::find_network(state.db.pool(), user_id).await? {
        return Ok(record);
    }
    let segment = db::user_segment(user_id);
    let record = NetworkRecord {
        user_id,
        network_name: network_name(user_id),
        network_secret_ciphertext: encrypt(&state.config, &random_secret())?,
        cidr: format!("10.144.{segment}.0/24"),
        version: 1,
        created_at: crate::util::now_ms(),
        rotated_at: None,
    };
    db::insert_network(state.db.pool(), &record).await?;
    // 并发下别人可能先插入，回读一次拿到权威行。
    db::find_network(state.db.pool(), user_id)
        .await?
        .ok_or_else(|| {
            EasyRemoteError::new(
                ErrorCode::InternalStorage,
                "network row vanished after insert",
            )
        })
}

/// 解密出可下发给客户端的网络密钥。
pub fn plaintext_secret(state: &AppState, record: &NetworkRecord) -> Result<String> {
    decrypt(&state.config, &record.network_secret_ciphertext)
}

/// 轮换密钥：返回新记录（版本已 +1）。
pub async fn rotate(state: &AppState, user_id: UserId) -> Result<NetworkRecord> {
    ensure_network(state, user_id).await?;
    let ciphertext = encrypt(&state.config, &random_secret())?;
    let record = db::rotate_network(state.db.pool(), user_id, &ciphertext, crate::util::now_ms())
        .await?
        .ok_or_else(|| {
            EasyRemoteError::new(ErrorCode::InternalStorage, "network row disappeared")
        })?;
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> ServerConfig {
        ServerConfig {
            jwt_secret: "unit-jwt-secret-0123456789".into(),
            ticket_secret: "unit-ticket-secret-0123456789".into(),
            relay_enabled: false,
            ..ServerConfig::default()
        }
    }

    #[test]
    fn secrets_round_trip_and_are_not_plaintext() {
        let cfg = config();
        let sealed = encrypt(&cfg, "super-secret-network-key").expect("seal");
        assert!(!sealed.contains("super-secret"));
        assert_eq!(
            decrypt(&cfg, &sealed).expect("open"),
            "super-secret-network-key"
        );
    }

    /// 派生模式下密文与会话票据密钥**强耦合**：换 ticket_secret 就解不开。
    /// 这不是 bug，是这个 fallback 的固有代价——生产必须显式配主密钥。
    #[test]
    fn a_derived_master_key_couples_to_the_ticket_secret() {
        let first = config();
        let sealed = encrypt(&first, "network-key").expect("seal");
        let mut second = config();
        second.ticket_secret = "rotated-ticket-secret-0123456789".into();
        assert!(
            decrypt(&second, &sealed).is_err(),
            "rotating ticket_secret must break the derived master key"
        );
    }

    /// 显式配了主密钥之后，换 ticket_secret 不影响网络密文。
    #[test]
    fn an_explicit_master_key_is_independent_of_the_ticket_secret() {
        let mut first = config();
        first.network_master_key = "explicit-network-master-key-0123".into();
        let sealed = encrypt(&first, "network-key").expect("seal");
        let mut second = config();
        second.network_master_key = "explicit-network-master-key-0123".into();
        second.ticket_secret = "rotated-ticket-secret-0123456789".into();
        assert_eq!(decrypt(&second, &sealed).expect("open"), "network-key");
    }

    /// 密文被改坏时报错，不 panic，也不返回半个明文。
    #[test]
    fn corrupted_ciphertext_is_an_error_not_a_panic() {
        let cfg = config();
        let sealed = encrypt(&cfg, "network-key").expect("seal");
        for broken in [
            String::new(),
            "zz".to_string(),
            "00".to_string(),
            sealed[..sealed.len() - 4].to_string(),
        ] {
            assert!(
                decrypt(&cfg, &broken).is_err(),
                "corrupted ciphertext {broken:?} must be an error"
            );
        }
    }

    /// 网络名不泄露账号信息，且不同账号必不相同。
    #[test]
    fn different_accounts_get_different_network_names() {
        let a = network_name(UserId::generate());
        let b = network_name(UserId::generate());
        assert_ne!(a, b);
    }

    #[test]
    fn network_names_are_stable_and_prefixed() {
        let id = UserId::generate();
        let name = network_name(id);
        assert!(name.starts_with("er-"));
        assert_eq!(name, network_name(id));
        assert_eq!(name.len(), 15);
    }
}
