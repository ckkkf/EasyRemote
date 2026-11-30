//! version_policy 表：版本下限与灰度比例（P10-T5）。

use super::records::VersionPolicyRecord;
use super::DbError;
use sqlx::PgPool;

/// 查某个平台的策略；没有就回退到 `*`。
pub async fn find_version_policy(
    pool: &PgPool,
    platform: &str,
) -> Result<Option<VersionPolicyRecord>, DbError> {
    Ok(sqlx::query_as::<_, VersionPolicyRecord>(
        "SELECT platform, min_supported_version, latest_version, rollout_percent, updated_at
           FROM version_policy
          WHERE platform = $1
          ORDER BY CASE WHEN platform = '*' THEN 1 ELSE 0 END
          LIMIT 1",
    )
    .bind(platform)
    .fetch_optional(pool)
    .await?)
}

/// 写入/更新一条策略（运营发布用）。
pub async fn upsert_version_policy(
    pool: &PgPool,
    record: &VersionPolicyRecord,
) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO version_policy (platform, min_supported_version, latest_version, rollout_percent, updated_at)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (platform) DO UPDATE
            SET min_supported_version = EXCLUDED.min_supported_version,
                latest_version = EXCLUDED.latest_version,
                rollout_percent = EXCLUDED.rollout_percent,
                updated_at = EXCLUDED.updated_at",
    )
    .bind(&record.platform)
    .bind(&record.min_supported_version)
    .bind(&record.latest_version)
    .bind(i32::from(record.rollout_percent))
    .bind(record.updated_at)
    .execute(pool)
    .await?;
    Ok(())
}
