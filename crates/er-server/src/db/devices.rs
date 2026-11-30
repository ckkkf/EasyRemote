//! devices 表：设备注册、查询、改名、撤销与删除。

use super::records::DeviceRecord;
use super::DbError;
use er_core::error::{EasyRemoteError, ErrorCode};
use er_core::ids::{DeviceId, UserId};
use sqlx::PgPool;

/// presence 快照的硬上限：账号设备数超过它时，快照只覆盖前 N 台。
const PRESENCE_SNAPSHOT_LIMIT: i64 = 200;

const DEVICE_COLUMNS: &str = "id, user_id, name, platform, app_version, os_version, public_key, \
    fingerprint, capabilities, token_hash, signing_key, device_code, virtual_ip, policy, \
    connect_password_hash, unattended_confirmed_at, can_host, trusted, revoked, last_seen, created_at";

pub async fn insert_device(pool: &PgPool, device: &DeviceRecord) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO devices (id, user_id, name, platform, app_version, os_version,
             public_key, fingerprint, capabilities, token_hash, signing_key, device_code,
             virtual_ip, policy, connect_password_hash, unattended_confirmed_at, can_host,
             trusted, revoked, last_seen, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                 $18, $19, $20, $21)",
    )
    .bind(device.id)
    .bind(device.user_id)
    .bind(&device.name)
    .bind(&device.platform)
    .bind(&device.app_version)
    .bind(&device.os_version)
    .bind(&device.public_key)
    .bind(&device.fingerprint)
    .bind(&device.capabilities)
    .bind(&device.token_hash)
    .bind(&device.signing_key)
    .bind(&device.device_code)
    .bind(&device.virtual_ip)
    .bind(&device.policy)
    .bind(&device.connect_password_hash)
    .bind(device.unattended_confirmed_at)
    .bind(device.can_host)
    .bind(device.trusted)
    .bind(device.revoked)
    .bind(device.last_seen)
    .bind(device.created_at)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn find_device(pool: &PgPool, id: DeviceId) -> Result<Option<DeviceRecord>, DbError> {
    Ok(sqlx::query_as::<_, DeviceRecord>(&format!(
        "SELECT {DEVICE_COLUMNS} FROM devices WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

/// 按 id + 归属查询：归属写进 SQL，查不到与「不存在」不可区分（R4.2）。
pub async fn find_device_owned(
    pool: &PgPool,
    id: DeviceId,
    user_id: UserId,
) -> Result<Option<DeviceRecord>, DbError> {
    Ok(sqlx::query_as::<_, DeviceRecord>(&format!(
        "SELECT {DEVICE_COLUMNS} FROM devices WHERE id = $1 AND user_id = $2"
    ))
    .bind(id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?)
}

pub async fn find_device_by_token_hash(
    pool: &PgPool,
    token_hash: &str,
) -> Result<Option<DeviceRecord>, DbError> {
    Ok(sqlx::query_as::<_, DeviceRecord>(&format!(
        "SELECT {DEVICE_COLUMNS} FROM devices WHERE token_hash = $1"
    ))
    .bind(token_hash)
    .fetch_optional(pool)
    .await?)
}

/// presence 快照用的全量列表（不对外分页，但必须有硬上限）。
pub async fn list_devices_for_presence(
    pool: &PgPool,
    user_id: UserId,
) -> Result<Vec<DeviceRecord>, DbError> {
    Ok(sqlx::query_as::<_, DeviceRecord>(&format!(
        "SELECT {DEVICE_COLUMNS} FROM devices WHERE user_id = $1 ORDER BY created_at ASC, id ASC LIMIT $2"
    ))
    .bind(user_id)
    .bind(PRESENCE_SNAPSHOT_LIMIT)
    .fetch_all(pool)
    .await?)
}

/// 游标分页：按 `(created_at, id)` 升序取下一页（多取一行用于判断 has_more）。
pub async fn list_devices_page(
    pool: &PgPool,
    user_id: UserId,
    after: Option<(i64, &str)>,
    limit: u32,
) -> Result<Vec<DeviceRecord>, DbError> {
    let (after_at, after_id) = match after {
        Some((created_at, id)) => (Some(created_at), Some(id)),
        None => (None, None),
    };
    Ok(sqlx::query_as::<_, DeviceRecord>(&format!(
        "SELECT {DEVICE_COLUMNS} FROM devices
         WHERE user_id = $1
           AND ($2::bigint IS NULL OR (created_at, id) > ($2::bigint, $3::text))
         ORDER BY created_at ASC, id ASC
         LIMIT $4"
    ))
    .bind(user_id)
    .bind(after_at)
    .bind(after_id)
    .bind(i64::from(limit) + 1)
    .fetch_all(pool)
    .await?)
}

pub async fn touch_device(pool: &PgPool, id: DeviceId, now_ms: i64) -> Result<(), DbError> {
    sqlx::query("UPDATE devices SET last_seen = $2 WHERE id = $1")
        .bind(id)
        .bind(now_ms)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn update_device(
    pool: &PgPool,
    id: DeviceId,
    name: Option<&str>,
    trusted: Option<bool>,
) -> Result<Option<DeviceRecord>, DbError> {
    Ok(sqlx::query_as::<_, DeviceRecord>(&format!(
        "UPDATE devices
         SET name = COALESCE($2, name), trusted = COALESCE($3, trusted)
         WHERE id = $1
         RETURNING {DEVICE_COLUMNS}"
    ))
    .bind(id)
    .bind(name)
    .bind(trusted)
    .fetch_optional(pool)
    .await?)
}

/// 标记设备已撤销。行保留，令牌检查从此返回 ER-2003。
pub async fn revoke_device(pool: &PgPool, id: DeviceId, now_ms: i64) -> Result<u64, DbError> {
    let result = sqlx::query(
        "UPDATE devices SET revoked = TRUE, last_seen = $2 WHERE id = $1 AND revoked = FALSE",
    )
    .bind(id)
    .bind(now_ms)
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

pub async fn delete_device(pool: &PgPool, id: DeviceId) -> Result<u64, DbError> {
    let result = sqlx::query("DELETE FROM devices WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected())
}

/// 账号网段：`10.144.<hash>.<host>`，同一个账号永远落在同一个 /24 里。
///
/// hash 取 user id 的 sha256 首字节映射到 1..=254，避免 0/255 这类网络号与广播地址。
pub fn user_segment(user_id: UserId) -> u8 {
    let digest = crate::util::sha256_hex(user_id.to_string().as_bytes());
    let byte = u8::from_str_radix(&digest[..2], 16).unwrap_or(0);
    byte % 254 + 1
}

/// 分配账号内唯一的 9 位设备码（随机 + 冲突重试）。
///
/// 唯一性由 `idx_devices_user_code` 兜底：即便并发抢到同一个码，插入时也会冲突，
/// 调用方重试即可（最多 8 次，1e9 空间下实际不会用满）。
pub async fn allocate_device_code(pool: &PgPool, user_id: UserId) -> Result<String, DbError> {
    for _ in 0..8 {
        let bytes = crate::util::random_bytes(4);
        let value = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) % 1_000_000_000;
        let code = format!("{value:09}");
        let taken: Option<i32> =
            sqlx::query_scalar("SELECT 1 FROM devices WHERE user_id = $1 AND device_code = $2")
                .bind(user_id)
                .bind(&code)
                .fetch_optional(pool)
                .await?;
        if taken.is_none() {
            return Ok(code);
        }
    }
    Err(DbError::Domain(EasyRemoteError::new(
        ErrorCode::InternalStorage,
        "cannot allocate a device code right now",
    )))
}

/// 在账号网段内分配最小空闲地址（2..=254），删除设备时由调用方释放。
pub async fn allocate_virtual_ip(pool: &PgPool, user_id: UserId) -> Result<String, DbError> {
    let used: Vec<String> = sqlx::query_scalar(
        "SELECT virtual_ip FROM devices WHERE user_id = $1 AND virtual_ip IS NOT NULL",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    let segment = user_segment(user_id);
    // 账号网段是 /24，去掉网络号/网关/广播后只剩 2..=254。
    // 用完了必须明确报「设备数到上限」，不能变成 500——那会让运营以为是服务挂了。
    for host in 2..=254u16 {
        let candidate = format!("10.144.{segment}.{host}");
        if !used.iter().any(|ip| ip == &candidate) {
            return Ok(candidate);
        }
    }
    Err(DbError::Domain(EasyRemoteError::new(
        ErrorCode::DeviceQuotaExceeded,
        "no virtual address left in this account segment",
    )))
}

/// 按设备码查（必须带 user_id：跨账号一律查不到，与「不存在」同响应）。
pub async fn find_device_by_code(
    pool: &PgPool,
    user_id: UserId,
    device_code: &str,
) -> Result<Option<DeviceRecord>, DbError> {
    Ok(sqlx::query_as::<_, DeviceRecord>(&format!(
        "SELECT {DEVICE_COLUMNS} FROM devices WHERE user_id = $1 AND device_code = $2"
    ))
    .bind(user_id)
    .bind(device_code)
    .fetch_optional(pool)
    .await?)
}

/// 更新连接策略（归属写进 WHERE，查不到就是没有）。
pub async fn set_device_policy(
    pool: &PgPool,
    device_id: DeviceId,
    user_id: UserId,
    policy: &str,
    connect_password_hash: Option<&str>,
    unattended_confirmed_at: Option<i64>,
) -> Result<Option<DeviceRecord>, DbError> {
    Ok(sqlx::query_as::<_, DeviceRecord>(&format!(
        "UPDATE devices
            SET policy = $3, connect_password_hash = $4, unattended_confirmed_at = $5
          WHERE id = $1 AND user_id = $2
          RETURNING {DEVICE_COLUMNS}"
    ))
    .bind(device_id)
    .bind(user_id)
    .bind(policy)
    .bind(connect_password_hash)
    .bind(unattended_confirmed_at)
    .fetch_optional(pool)
    .await?)
}

/// 删除该设备的所有连接验证码记录（撤销/删除时调用，P3-T7）。
pub async fn delete_device_pins(pool: &PgPool, device_id: DeviceId) -> Result<u64, DbError> {
    let result = sqlx::query("DELETE FROM device_pins WHERE device_id = $1")
        .bind(device_id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected())
}

/// 按公钥查本账号下是否已有设备（P3-T2：一台设备只绑一次）。
///
/// 只按 `user_id` 过滤（R4.2）：别人的公钥查不到，返回 `None`。
pub async fn find_device_by_public_key(
    pool: &PgPool,
    user_id: er_core::ids::UserId,
    public_key: &str,
) -> Result<Option<er_core::ids::DeviceId>, DbError> {
    let id: Option<er_core::ids::DeviceId> =
        sqlx::query_scalar("SELECT id FROM devices WHERE user_id = $1 AND public_key = $2 LIMIT 1")
            .bind(user_id)
            .bind(public_key)
            .fetch_optional(pool)
            .await?;
    Ok(id)
}
