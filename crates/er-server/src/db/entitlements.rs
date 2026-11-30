//! entitlements 表：账号权益读取（P4-T6）。
//!
//! 没有行时按免费档返回，不写库——权益由运营后台（P10）写入。

use super::records::EntitlementsRecord;
use super::DbError;
use er_core::ids::UserId;
use sqlx::PgPool;

/// 读取账号权益；没有记录时返回 `None`，由调用方套默认免费档。
pub async fn find_entitlements(
    pool: &PgPool,
    user_id: UserId,
) -> Result<Option<EntitlementsRecord>, DbError> {
    Ok(sqlx::query_as::<_, EntitlementsRecord>(
        "SELECT user_id, plan, max_height, max_fps, max_kbps, updated_at
           FROM entitlements WHERE user_id = $1",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?)
}
