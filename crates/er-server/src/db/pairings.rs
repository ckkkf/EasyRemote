//! pairings 表：配对码创建、尝试计数、确认与过期清理。

use super::records::PairingRecord;
use super::DbError;
use er_core::ids::PairingId;
use sqlx::PgPool;

pub async fn insert_pairing(pool: &PgPool, pairing: &PairingRecord) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO pairings (id, user_id, device_id, code_hash, attempts, confirmed, created_at, expires_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(pairing.id)
    .bind(pairing.user_id)
    .bind(pairing.device_id)
    .bind(&pairing.code_hash)
    .bind(pairing.attempts as i32)
    .bind(pairing.confirmed)
    .bind(pairing.created_at)
    .bind(pairing.expires_at)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn find_pairing(pool: &PgPool, id: PairingId) -> Result<Option<PairingRecord>, DbError> {
    Ok(sqlx::query_as::<_, PairingRecord>(
        "SELECT id, user_id, device_id, code_hash, attempts, confirmed, created_at, expires_at
         FROM pairings WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub async fn bump_pairing_attempt(pool: &PgPool, id: PairingId) -> Result<u32, DbError> {
    let attempts: i32 = sqlx::query_scalar(
        "UPDATE pairings SET attempts = attempts + 1 WHERE id = $1 RETURNING attempts",
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok(attempts as u32)
}

pub async fn confirm_pairing(pool: &PgPool, id: PairingId) -> Result<(), DbError> {
    sqlx::query("UPDATE pairings SET confirmed = TRUE WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn prune_pairings(pool: &PgPool, now_ms: i64) -> Result<u64, DbError> {
    let result = sqlx::query("DELETE FROM pairings WHERE expires_at < $1")
        .bind(now_ms)
        .execute(pool)
        .await?;
    Ok(result.rows_affected())
}

/// 游标分页列出本账号的配对记录（G34）。
///
/// 排序用 `(created_at, id)` **倒序**：配对是「最近发生的更有用」，
/// 与设备列表的升序不同。多取一行用于判断 `has_more`（R8.2）。
pub async fn list_pairings_page(
    pool: &PgPool,
    user_id: er_core::ids::UserId,
    before: Option<(i64, &str)>,
    limit: u32,
) -> Result<Vec<PairingRecord>, DbError> {
    let (before_at, before_id) = match before {
        Some((created_at, id)) => (Some(created_at), Some(id)),
        None => (None, None),
    };
    Ok(sqlx::query_as::<_, PairingRecord>(
        "SELECT id, user_id, device_id, code_hash, attempts, confirmed, created_at, expires_at
         FROM pairings
         WHERE user_id = $1
           AND ($2::bigint IS NULL OR (created_at, id) < ($2::bigint, $3::text))
         ORDER BY created_at DESC, id DESC
         LIMIT $4",
    )
    .bind(user_id)
    .bind(before_at)
    .bind(before_id)
    .bind(i64::from(limit) + 1)
    .fetch_all(pool)
    .await?)
}

/// 按 id 查配对记录，**归属写进 SQL**（R4.2）：查不到与越权返回同一个 `None`。
pub async fn find_pairing_owned(
    pool: &PgPool,
    id: PairingId,
    user_id: er_core::ids::UserId,
) -> Result<Option<PairingRecord>, DbError> {
    Ok(sqlx::query_as::<_, PairingRecord>(
        "SELECT id, user_id, device_id, code_hash, attempts, confirmed, created_at, expires_at
         FROM pairings WHERE id = $1 AND user_id = $2",
    )
    .bind(id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?)
}

/// 删掉某台设备的全部配对记录（G19）：设备被撤销/移除时，
/// 它名下未过期的配对码不该还能被确认。
pub async fn delete_pairings_for_device(
    pool: &PgPool,
    device_id: er_core::ids::DeviceId,
) -> Result<u64, DbError> {
    let result = sqlx::query("DELETE FROM pairings WHERE device_id = $1")
        .bind(device_id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected())
}
