//! candidates 表：候选地址幂等写入、代次推进与列表。

use super::records::CandidateRecord;
use super::DbError;
use er_core::ids::{DeviceId, SessionId};
use sqlx::PgPool;

pub async fn upsert_candidates(
    pool: &PgPool,
    session_id: SessionId,
    device_id: DeviceId,
    generation: u32,
    payload: &str,
    now_ms: i64,
) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO candidates (session_id, device_id, generation, payload, created_at)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (session_id, device_id, generation)
         DO UPDATE SET payload = EXCLUDED.payload, created_at = EXCLUDED.created_at",
    )
    .bind(session_id)
    .bind(device_id)
    .bind(generation as i32)
    .bind(payload)
    .bind(now_ms)
    .execute(pool)
    .await?;
    Ok(())
}

/// 该设备在本次会话里下一个可用的代次（没有历史时为 1）。
pub async fn next_candidate_generation(
    pool: &PgPool,
    session_id: SessionId,
    device_id: DeviceId,
) -> Result<u32, DbError> {
    let current: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(generation), 0) FROM candidates WHERE session_id = $1 AND device_id = $2",
    )
    .bind(session_id)
    .bind(device_id)
    .fetch_one(pool)
    .await?;
    Ok(current as u32 + 1)
}

/// 单次候选查询的硬上限。
///
/// 候选是「每次提交最多 32 条 + 代数递增」累积的，长时间会话会越积越多；
/// 不设上限就是无界查询（R8.2）。取最近的两代（64 条）足够打洞用——
/// 旧代地址早就失效了，回传它们只会让对端多试无用地址。
const MAX_CANDIDATE_ROWS: i64 = 64;

pub async fn list_candidates(
    pool: &PgPool,
    session_id: SessionId,
) -> Result<Vec<CandidateRecord>, DbError> {
    Ok(sqlx::query_as::<_, CandidateRecord>(
        "SELECT device_id, generation, payload FROM candidates
         WHERE session_id = $1 ORDER BY generation DESC, id DESC LIMIT $2",
    )
    .bind(session_id)
    .bind(MAX_CANDIDATE_ROWS)
    .fetch_all(pool)
    .await?)
}
