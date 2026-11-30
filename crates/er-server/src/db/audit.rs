//! audit_log 表：审计写入与按动作计数。

use super::records::{AuditEntry, AuditRecord};
use super::DbError;
use sqlx::PgPool;

pub async fn insert_audit(pool: &PgPool, entry: &AuditEntry) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO audit_log (at, action, actor_user_id, actor_device_id, target, detail, remote_addr)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(entry.at)
    .bind(&entry.action)
    .bind(entry.actor_user_id)
    .bind(entry.actor_device_id)
    .bind(&entry.target)
    .bind(&entry.detail)
    .bind(&entry.remote_addr)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn count_audit(pool: &PgPool, action: &str) -> Result<i64, DbError> {
    Ok(
        sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE action = $1")
            .bind(action)
            .fetch_one(pool)
            .await?,
    )
}

/// 本人审计流水：按 `(at, id)` 倒序游标分页，可再按 action 过滤。
///
/// `before` 是上一页最后一条的 `(at, id)`；返回行数 = limit + 1 时说明还有下一页。
pub async fn list_audit_page(
    pool: &PgPool,
    user_id: &str,
    action: Option<&str>,
    before: Option<(i64, i64)>,
    limit: u32,
) -> Result<Vec<AuditRecord>, DbError> {
    let (before_at, before_id) = match before {
        Some((at, id)) => (Some(at), Some(id)),
        None => (None, None),
    };
    Ok(sqlx::query_as::<_, AuditRecord>(
        "SELECT id, at, action, actor_user_id, actor_device_id, target, detail
         FROM audit_log
         WHERE actor_user_id = $1
           AND ($2::text IS NULL OR action = $2)
           AND ($3::bigint IS NULL OR (at, id) < ($3::bigint, $4::bigint))
         ORDER BY at DESC, id DESC
         LIMIT $5",
    )
    .bind(user_id)
    .bind(action)
    .bind(before_at)
    .bind(before_id)
    .bind(i64::from(limit) + 1)
    .fetch_all(pool)
    .await?)
}

/// 全量审计（运营域，P10-T2）：不按用户过滤，可按 action 过滤。
pub async fn list_audit_all(
    pool: &PgPool,
    action: Option<&str>,
    before: Option<(i64, i64)>,
    limit: u32,
) -> Result<Vec<AuditRecord>, DbError> {
    let (before_at, before_id) = match before {
        Some((at, id)) => (Some(at), Some(id)),
        None => (None, None),
    };
    Ok(sqlx::query_as::<_, AuditRecord>(
        "SELECT id, at, action, actor_user_id, actor_device_id, target, detail
         FROM audit_log
         WHERE ($1::text IS NULL OR action = $1)
           AND ($2::bigint IS NULL OR (at, id) < ($2::bigint, $3::bigint))
         ORDER BY at DESC, id DESC
         LIMIT $4",
    )
    .bind(action)
    .bind(before_at)
    .bind(before_id)
    .bind(i64::from(limit) + 1)
    .fetch_all(pool)
    .await?)
}
