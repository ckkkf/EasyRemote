//! users 表：账号创建与按邮箱/ID 查询。

use super::records::UserRecord;
use super::DbError;
use er_core::error::{EasyRemoteError, ErrorCode};
use er_core::ids::UserId;
use sqlx::PgPool;

pub async fn insert_user(pool: &PgPool, user: &UserRecord) -> Result<(), DbError> {
    let result = sqlx::query(
        "INSERT INTO users (id, email, username, display_name, password_hash, status, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(user.id)
    .bind(&user.email)
    .bind(&user.username)
    .bind(&user.display_name)
    .bind(&user.password_hash)
    .bind(&user.status)
    .bind(user.created_at)
    .execute(pool)
    .await;
    match result {
        Ok(_) => Ok(()),
        // 唯一约束冲突是业务错误；按约束名区分是邮箱还是用户名被占用。
        Err(sqlx::Error::Database(db)) if db.is_unique_violation() => {
            let username_conflict = db
                .constraint()
                .map(|name| name.contains("username"))
                .unwrap_or(false);
            let error = if username_conflict {
                EasyRemoteError::new(ErrorCode::AuthUsernameTaken, "username is already taken")
            } else {
                EasyRemoteError::new(ErrorCode::AuthEmailTaken, "email is already registered")
            };
            Err(DbError::Domain(error))
        }
        Err(err) => Err(err.into()),
    }
}

pub async fn find_user_by_email(pool: &PgPool, email: &str) -> Result<Option<UserRecord>, DbError> {
    Ok(sqlx::query_as::<_, UserRecord>(
        "SELECT id, email, username, display_name, password_hash, status, created_at
         FROM users WHERE email = $1",
    )
    .bind(email)
    .fetch_optional(pool)
    .await?)
}

/// 按用户名查（大小写不敏感：入库前已统一小写）。
pub async fn find_user_by_username(
    pool: &PgPool,
    username: &str,
) -> Result<Option<UserRecord>, DbError> {
    Ok(sqlx::query_as::<_, UserRecord>(
        "SELECT id, email, username, display_name, password_hash, status, created_at
         FROM users WHERE username = $1",
    )
    .bind(username)
    .fetch_optional(pool)
    .await?)
}

/// 登录标识：先按邮箱精确匹配，再按用户名匹配（两者都可能与对方重名）。
pub async fn find_user_by_identifier(
    pool: &PgPool,
    identifier: &str,
) -> Result<Option<UserRecord>, DbError> {
    if let Some(user) = find_user_by_email(pool, identifier).await? {
        return Ok(Some(user));
    }
    find_user_by_username(pool, identifier).await
}

/// 封禁 / 解封。返回受影响行数，0 表示用户不存在或状态未变。
pub async fn set_user_status(pool: &PgPool, id: UserId, status: &str) -> Result<u64, DbError> {
    let result = sqlx::query("UPDATE users SET status = $2 WHERE id = $1 AND status <> $2")
        .bind(id)
        .bind(status)
        .execute(pool)
        .await?;
    Ok(result.rows_affected())
}

pub async fn find_user_by_id(pool: &PgPool, id: UserId) -> Result<Option<UserRecord>, DbError> {
    Ok(sqlx::query_as::<_, UserRecord>(
        "SELECT id, email, username, display_name, password_hash, status, created_at
         FROM users WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

/// 更新口令哈希（G34 改密接口）。
///
/// 返回是否真的改了一行：0 表示用户不存在或已被删除，调用方按「不存在」处理。
pub async fn update_password_hash(
    pool: &PgPool,
    user_id: UserId,
    password_hash: &str,
) -> Result<u64, DbError> {
    let result = sqlx::query("UPDATE users SET password_hash = $2 WHERE id = $1")
        .bind(user_id)
        .bind(password_hash)
        .execute(pool)
        .await?;
    Ok(result.rows_affected())
}
