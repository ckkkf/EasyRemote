//! release_artifacts 表（P10-T6）。

use super::records::ReleaseArtifactRecord;
use super::DbError;
use sqlx::PgPool;

/// 取某平台的最新产物（按 published_at 倒序）。
pub async fn latest_release(
    pool: &PgPool,
    platform: &str,
) -> Result<Option<ReleaseArtifactRecord>, DbError> {
    Ok(sqlx::query_as::<_, ReleaseArtifactRecord>(
        "SELECT platform, version, url, sha256, signature, notes_url, published_at
           FROM release_artifacts
          WHERE platform = $1
          ORDER BY published_at DESC
          LIMIT 1",
    )
    .bind(platform)
    .fetch_optional(pool)
    .await?)
}

/// 写入一条产物（同平台同版本覆盖）。
pub async fn upsert_release(pool: &PgPool, record: &ReleaseArtifactRecord) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO release_artifacts (platform, version, url, sha256, signature, notes_url, published_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (platform, version) DO UPDATE
            SET url = EXCLUDED.url,
                sha256 = EXCLUDED.sha256,
                signature = EXCLUDED.signature,
                notes_url = EXCLUDED.notes_url,
                published_at = EXCLUDED.published_at",
    )
    .bind(&record.platform)
    .bind(&record.version)
    .bind(&record.url)
    .bind(&record.sha256)
    .bind(&record.signature)
    .bind(&record.notes_url)
    .bind(record.published_at)
    .execute(pool)
    .await?;
    Ok(())
}
