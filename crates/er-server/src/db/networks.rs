//! networks 表：账号虚拟网络的读取、创建与轮换（P5-T1）。

use super::records::NetworkRecord;
use super::DbError;
use er_core::ids::UserId;
use sqlx::PgPool;

const NETWORK_COLUMNS: &str =
    "user_id, network_name, network_secret_ciphertext, cidr, version, created_at, rotated_at";

pub async fn find_network(
    pool: &PgPool,
    user_id: UserId,
) -> Result<Option<NetworkRecord>, DbError> {
    Ok(sqlx::query_as::<_, NetworkRecord>(&format!(
        "SELECT {NETWORK_COLUMNS} FROM networks WHERE user_id = $1"
    ))
    .bind(user_id)
    .fetch_optional(pool)
    .await?)
}

pub async fn insert_network(pool: &PgPool, record: &NetworkRecord) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO networks (user_id, network_name, network_secret_ciphertext, cidr, version,
             created_at, rotated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (user_id) DO NOTHING",
    )
    .bind(record.user_id)
    .bind(&record.network_name)
    .bind(&record.network_secret_ciphertext)
    .bind(&record.cidr)
    .bind(record.version)
    .bind(record.created_at)
    .bind(record.rotated_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// 轮换密钥：写新密文、版本 +1、记轮换时间。
pub async fn rotate_network(
    pool: &PgPool,
    user_id: UserId,
    ciphertext: &str,
    rotated_at: i64,
) -> Result<Option<NetworkRecord>, DbError> {
    Ok(sqlx::query_as::<_, NetworkRecord>(&format!(
        "UPDATE networks
            SET network_secret_ciphertext = $2, version = version + 1, rotated_at = $3
          WHERE user_id = $1
          RETURNING {NETWORK_COLUMNS}"
    ))
    .bind(user_id)
    .bind(ciphertext)
    .bind(rotated_at)
    .fetch_optional(pool)
    .await?)
}
