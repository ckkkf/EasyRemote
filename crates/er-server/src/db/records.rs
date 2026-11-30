//! 数据行结构：与 Postgres 表一一对应，只承载数据，不含查询逻辑。
//!
//! 时间戳统一是 Unix 毫秒（BIGINT → i64）；布尔列在库里是 BOOLEAN；
//! `permissions`/`attempts`/`generation` 在库里是 INTEGER，用 `try_from` 收敛到窄类型。

use er_core::ids::{DeviceId, PairingId, SessionId, UserId};
use sqlx::FromRow;

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct UserRecord {
    pub id: UserId,
    pub email: String,
    /// 登录用的短名；唯一，大小写不敏感（入库前统一小写）。
    pub username: String,
    pub display_name: String,
    pub password_hash: String,
    /// `active` / `banned`；封禁由服务端判定，客户端不可信。
    pub status: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct DeviceRecord {
    pub id: DeviceId,
    pub user_id: UserId,
    pub name: String,
    pub platform: String,
    pub app_version: String,
    pub os_version: String,
    pub public_key: String,
    pub fingerprint: String,
    pub capabilities: String,
    pub token_hash: String,
    /// 请求签名密钥（P2-T6）；注册时生成并只下发一次。
    pub signing_key: Option<String>,
    /// 9 位设备码，账号内唯一（P3-T1）。
    pub device_code: String,
    /// 账号网段内的固定虚拟 IP（P3-T4）。
    pub virtual_ip: Option<String>,
    /// 连接策略：approval / password / unattended。
    pub policy: String,
    /// 连接验证码的 Argon2id 哈希（policy=password 时有效）。
    pub connect_password_hash: Option<String>,
    /// unattended 的二次确认时间戳；为空表示未确认、策略不生效。
    pub unattended_confirmed_at: Option<i64>,
    /// 是否允许作为被控端。
    pub can_host: bool,
    pub trusted: bool,
    pub revoked: bool,
    pub last_seen: i64,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct PairingRecord {
    pub id: PairingId,
    pub user_id: UserId,
    pub device_id: DeviceId,
    pub code_hash: String,
    #[sqlx(try_from = "i32")]
    pub attempts: u32,
    pub confirmed: bool,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct SessionRecord {
    pub id: SessionId,
    pub host_device_id: DeviceId,
    pub controller_device_id: DeviceId,
    pub controller_name: String,
    pub state: String,
    pub mode: String,
    #[sqlx(try_from = "i32")]
    pub permissions: u8,
    pub reason: Option<String>,
    pub ticket: Option<String>,
    pub relay_json: Option<String>,
    pub created_at: i64,
    pub expires_at: i64,
    pub approved_at: Option<i64>,
    pub ended_at: Option<i64>,
    /// 两端都上报后才写入（P4-T4）。
    pub activated_at: Option<i64>,
    pub host_activated_at: Option<i64>,
    pub controller_activated_at: Option<i64>,
    /// 实际路径：direct / relay（P5-T8，客户端上报）。
    pub path_kind: Option<String>,
    pub path_reported_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct CandidateRecord {
    pub device_id: DeviceId,
    #[sqlx(try_from = "i32")]
    pub generation: u32,
    pub payload: String,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct RefreshRecord {
    pub jti: String,
    pub user_id: UserId,
    pub family_id: String,
    pub token_hash: String,
    pub issued_at: i64,
    pub expires_at: i64,
    pub used_at: Option<i64>,
    pub revoked: bool,
}

/// 审计只写不读，不需要 `FromRow`。
#[derive(Debug, Clone, Default)]
pub struct AuditEntry {
    pub at: i64,
    pub action: String,
    pub actor_user_id: Option<UserId>,
    pub actor_device_id: Option<DeviceId>,
    pub target: Option<String>,
    pub detail: Option<String>,
    pub remote_addr: Option<String>,
}

/// 审计行（查询用）。`detail` 只在服务端保留，不下发给客户端（R5）。
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AuditRecord {
    pub id: i64,
    pub at: i64,
    pub action: String,
    pub actor_user_id: Option<String>,
    pub actor_device_id: Option<String>,
    pub target: Option<String>,
    pub detail: Option<String>,
}

/// 账号权益（`entitlements` 表，P4-T6 下发）。
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct EntitlementsRecord {
    pub user_id: UserId,
    pub plan: String,
    #[sqlx(try_from = "i32")]
    pub max_height: u32,
    #[sqlx(try_from = "i32")]
    pub max_fps: u32,
    #[sqlx(try_from = "i32")]
    pub max_kbps: u32,
    pub updated_at: i64,
}

/// 账号虚拟网络（P5-T1）。
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct NetworkRecord {
    pub user_id: UserId,
    pub network_name: String,
    pub network_secret_ciphertext: String,
    pub cidr: String,
    pub version: i32,
    pub created_at: i64,
    pub rotated_at: Option<i64>,
}

/// 版本策略（P10-T5）。
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct VersionPolicyRecord {
    pub platform: String,
    pub min_supported_version: String,
    pub latest_version: String,
    #[sqlx(try_from = "i32")]
    pub rollout_percent: u8,
    pub updated_at: i64,
}

/// 发布产物（P10-T6）。
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ReleaseArtifactRecord {
    pub platform: String,
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub signature: String,
    pub notes_url: Option<String>,
    pub published_at: i64,
}
