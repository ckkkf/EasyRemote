//! sessions 表：会话创建、状态保存、按账号查询与过期扫描。

use super::records::SessionRecord;
use super::DbError;
use er_core::ids::{DeviceId, SessionId, UserId};
use sqlx::PgPool;

const SESSION_COLUMNS: &str =
    "id, host_device_id, controller_device_id, controller_name, state, mode, \
    permissions, reason, ticket, relay_json, created_at, expires_at, approved_at, ended_at, \
    activated_at, host_activated_at, controller_activated_at, path_kind, path_reported_at";

pub async fn insert_session(pool: &PgPool, session: &SessionRecord) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO sessions (id, host_device_id, controller_device_id, controller_name, state,
             mode, permissions, reason, ticket, relay_json, created_at, expires_at, approved_at, ended_at,
             activated_at, host_activated_at, controller_activated_at, path_kind, path_reported_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19)",
    )
    .bind(session.id)
    .bind(session.host_device_id)
    .bind(session.controller_device_id)
    .bind(&session.controller_name)
    .bind(&session.state)
    .bind(&session.mode)
    .bind(session.permissions as i32)
    .bind(&session.reason)
    .bind(&session.ticket)
    .bind(&session.relay_json)
    .bind(session.created_at)
    .bind(session.expires_at)
    .bind(session.approved_at)
    .bind(session.ended_at)
    .bind(session.activated_at)
    .bind(session.host_activated_at)
    .bind(session.controller_activated_at)
    .bind(&session.path_kind)
    .bind(session.path_reported_at)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn save_session(pool: &PgPool, session: &SessionRecord) -> Result<(), DbError> {
    sqlx::query(
        "UPDATE sessions SET state = $2, ticket = $3, relay_json = $4, approved_at = $5, ended_at = $6,
             activated_at = $7, host_activated_at = $8, controller_activated_at = $9,
             path_kind = $10, path_reported_at = $11
         WHERE id = $1",
    )
    .bind(session.id)
    .bind(&session.state)
    .bind(&session.ticket)
    .bind(&session.relay_json)
    .bind(session.approved_at)
    .bind(session.ended_at)
    .bind(session.activated_at)
    .bind(session.host_activated_at)
    .bind(session.controller_activated_at)
    .bind(&session.path_kind)
    .bind(session.path_reported_at)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn find_session(pool: &PgPool, id: SessionId) -> Result<Option<SessionRecord>, DbError> {
    Ok(sqlx::query_as::<_, SessionRecord>(&format!(
        "SELECT {SESSION_COLUMNS} FROM sessions WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

/// 游标分页：按 `(created_at, id)` 倒序取下一页；`participant` 有值时只看该设备参与的会话。
pub async fn list_sessions_page(
    pool: &PgPool,
    user_id: UserId,
    participant: Option<DeviceId>,
    before: Option<(i64, &str)>,
    limit: u32,
) -> Result<Vec<SessionRecord>, DbError> {
    let (before_at, before_id) = match before {
        Some((created_at, id)) => (Some(created_at), Some(id)),
        None => (None, None),
    };
    Ok(sqlx::query_as::<_, SessionRecord>(
        "SELECT s.id, s.host_device_id, s.controller_device_id, s.controller_name, s.state, s.mode,
                s.permissions, s.reason, s.ticket, s.relay_json, s.created_at, s.expires_at,
                s.approved_at, s.ended_at, s.activated_at, s.host_activated_at,
                s.controller_activated_at, s.path_kind, s.path_reported_at
         FROM sessions s JOIN devices d ON d.id = s.host_device_id
         WHERE d.user_id = $1
           AND ($2::text IS NULL OR s.host_device_id = $2 OR s.controller_device_id = $2)
           AND ($3::bigint IS NULL OR (s.created_at, s.id) < ($3::bigint, $4::text))
         ORDER BY s.created_at DESC, s.id DESC
         LIMIT $5",
    )
    .bind(user_id)
    .bind(participant)
    .bind(before_at)
    .bind(before_id)
    .bind(i64::from(limit) + 1)
    .fetch_all(pool)
    .await?)
}

/// 已过期但仍处于 pending/approved/active 的会话（维护任务用）。
/// 单次过期扫描的上限。
///
/// 维护任务每 30 秒跑一次；一次处理太多会让事务变长、锁住会话表（R8.1/R10）。
/// 500 条足够——真的积压了几万条时，几个周期也能清完，期间不影响新请求。
pub const MAX_EXPIRE_BATCH: i64 = 500;

/// 把到期的会话一次性标成 expired，并返回这些行（用于扇出与释放中继）。
///
/// **一条语句完成**：以前是「查出来 → 循环 save_session」，N 个会话 N 次往返（违反 R8.1）。
/// 现在 `UPDATE ... WHERE id IN (SELECT ... LIMIT)` + `RETURNING` 一次搞定，
/// 行数还被 LIMIT 兜住。
pub async fn expire_sessions_bulk(
    pool: &PgPool,
    now_ms: i64,
) -> Result<Vec<SessionRecord>, DbError> {
    Ok(sqlx::query_as::<_, SessionRecord>(&format!(
        "UPDATE sessions SET state = 'expired'
          WHERE id IN (
              SELECT id FROM sessions
               WHERE expires_at <= $1 AND state IN ('pending', 'approved', 'active')
               ORDER BY expires_at ASC
               LIMIT $2
          )
      RETURNING {SESSION_COLUMNS}"
    ))
    .bind(now_ms)
    .bind(MAX_EXPIRE_BATCH)
    .fetch_all(pool)
    .await?)
}

/// 活跃会话数（pending/approved/active），给 `/metrics` 用。
///
/// 这里的 `COUNT(*)` 是 R10 的例外，理由：`idx_sessions_state`（迁移 0012）让
/// 它只扫活跃会话那部分索引，而不是整张表；而活跃会话本身是「当前在线连接数」量级，
/// 不是历史总量。仍然不要在历史大表上照抄这个写法。
pub async fn count_active_sessions(pool: &PgPool) -> Result<i64, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*) FROM sessions WHERE state IN ('pending', 'approved', 'active')",
    )
    .fetch_one(pool)
    .await?)
}

/// 取出该设备当前有效的一次性配对 PIN（未消费、未过期）。
pub async fn find_active_device_pin(
    pool: &PgPool,
    device_id: DeviceId,
    now: i64,
) -> Result<Option<String>, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT pin_hash FROM device_pins
          WHERE device_id = $1 AND consumed = FALSE AND expires_at > $2",
    )
    .bind(device_id)
    .bind(now)
    .fetch_optional(pool)
    .await?)
}

/// 消费掉该设备的配对 PIN（用后即焚）。
pub async fn consume_device_pin(pool: &PgPool, device_id: DeviceId) -> Result<u64, DbError> {
    let result = sqlx::query(
        "UPDATE device_pins SET consumed = TRUE WHERE device_id = $1 AND consumed = FALSE",
    )
    .bind(device_id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

/// 写入（覆盖）该设备的配对 PIN：一台设备同时只有一个有效 PIN。
pub async fn upsert_device_pin(
    pool: &PgPool,
    device_id: DeviceId,
    session_id: Option<SessionId>,
    pin_hash: &str,
    created_at: i64,
    expires_at: i64,
) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO device_pins (device_id, session_id, pin_hash, created_at, expires_at, consumed)
         VALUES ($1, $2, $3, $4, $5, FALSE)
         ON CONFLICT (device_id) DO UPDATE
            SET session_id = EXCLUDED.session_id,
                pin_hash = EXCLUDED.pin_hash,
                created_at = EXCLUDED.created_at,
                expires_at = EXCLUDED.expires_at,
                consumed = FALSE",
    )
    .bind(device_id)
    .bind(session_id)
    .bind(pin_hash)
    .bind(created_at)
    .bind(expires_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// 全量会话（运营域，P10-T2）：不按用户过滤，按 `(created_at, id)` 倒序游标。
pub async fn list_all_sessions_page(
    pool: &PgPool,
    before: Option<(i64, &str)>,
    limit: u32,
) -> Result<Vec<SessionRecord>, DbError> {
    let (before_at, before_id) = match before {
        Some((at, id)) => (Some(at), Some(id)),
        None => (None, None),
    };
    Ok(sqlx::query_as::<_, SessionRecord>(
        "SELECT id, host_device_id, controller_device_id, controller_name, state, mode,
                permissions, reason, ticket, relay_json, created_at, expires_at, approved_at,
                ended_at, activated_at, host_activated_at, controller_activated_at, path_kind,
                path_reported_at
           FROM sessions
          WHERE ($1::bigint IS NULL OR (created_at, id) < ($1::bigint, $2::text))
          ORDER BY created_at DESC, id DESC
          LIMIT $3",
    )
    .bind(before_at)
    .bind(before_id)
    .bind(i64::from(limit) + 1)
    .fetch_all(pool)
    .await?)
}
