//! refresh_tokens 表：刷新令牌签发、消费、家族撤销与清理。

use super::records::RefreshRecord;
use super::DbError;
use er_core::ids::UserId;
use sqlx::PgPool;

pub async fn insert_refresh(pool: &PgPool, record: &RefreshRecord) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO refresh_tokens (jti, user_id, family_id, token_hash, issued_at, expires_at, used_at, revoked)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(&record.jti)
    .bind(record.user_id)
    .bind(&record.family_id)
    .bind(&record.token_hash)
    .bind(record.issued_at)
    .bind(record.expires_at)
    .bind(record.used_at)
    .bind(record.revoked)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn find_refresh(pool: &PgPool, jti: &str) -> Result<Option<RefreshRecord>, DbError> {
    Ok(sqlx::query_as::<_, RefreshRecord>(
        "SELECT jti, user_id, family_id, token_hash, issued_at, expires_at, used_at, revoked
         FROM refresh_tokens WHERE jti = $1",
    )
    .bind(jti)
    .fetch_optional(pool)
    .await?)
}

/// 标记令牌已消费；返回受影响行数，调用方据此发现并发轮换竞争。
pub async fn mark_refresh_used(pool: &PgPool, jti: &str, now_ms: i64) -> Result<u64, DbError> {
    let result =
        sqlx::query("UPDATE refresh_tokens SET used_at = $2 WHERE jti = $1 AND used_at IS NULL")
            .bind(jti)
            .bind(now_ms)
            .execute(pool)
            .await?;
    Ok(result.rows_affected())
}

pub async fn revoke_family(pool: &PgPool, family_id: &str) -> Result<u64, DbError> {
    let result = sqlx::query("UPDATE refresh_tokens SET revoked = TRUE WHERE family_id = $1")
        .bind(family_id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected())
}

pub async fn revoke_refresh(pool: &PgPool, jti: &str) -> Result<u64, DbError> {
    let result = sqlx::query("UPDATE refresh_tokens SET revoked = TRUE WHERE jti = $1")
        .bind(jti)
        .execute(pool)
        .await?;
    Ok(result.rows_affected())
}

pub async fn revoke_user_refresh(pool: &PgPool, user_id: UserId) -> Result<u64, DbError> {
    let result = sqlx::query("UPDATE refresh_tokens SET revoked = TRUE WHERE user_id = $1")
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected())
}

pub async fn prune_refresh_tokens(pool: &PgPool, now_ms: i64) -> Result<u64, DbError> {
    let result = sqlx::query(
        "DELETE FROM refresh_tokens WHERE expires_at < $1 OR (revoked = TRUE AND used_at IS NOT NULL)",
    )
    .bind(now_ms)
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}
