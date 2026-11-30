//! Postgres 持久化层（sqlx）。
//!
//! 连接池由 sqlx 管理，启动时跑 `migrations/` 里的迁移；所有查询函数都接收
//! `&PgPool`，不再有「单连接 + Mutex」的串行瓶颈（ADR-0011）。
//!
//! 边界：只做 SQL 读写与迁移，不含业务判定（在 `service`）与鉴权（在 `auth`）。
//! 子模块按表拆分，调用方仍用 `db::insert_user` 这类路径：
//!
//! * [records]：数据行结构（`FromRow`）；
//! * users / devices / pairings / sessions / candidates / refresh / audit：按表的查询函数。
//!
//! 失败一律折叠成 `InternalStorage`，SQL 原文只进日志（R5）。

use er_core::error::{EasyRemoteError, ErrorCode};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use std::str::FromStr;
use std::time::Duration;

mod audit;
mod candidates;
mod devices;
mod entitlements;
mod networks;
mod pairings;
mod records;
mod refresh;
mod releases;
mod sessions;
mod users;
mod versions;

// 这个文件里有 6 条 DB 用例，但一直没被 include——
// 2026-11-30 扫「tests.rs 是否被编译」时才发现（`check-test-modules.sh`）。
#[cfg(test)]
mod tests;

pub use audit::*;
pub use candidates::*;
pub use devices::*;
pub use entitlements::*;
pub use networks::*;
pub use pairings::*;
pub use records::*;
pub use refresh::*;
pub use releases::*;
pub use sessions::*;
pub use users::*;
pub use versions::*;

/// 本地 dev compose 里的默认测试库（见 `deploy/docker-compose.dev.yml`）。
pub const DEFAULT_TEST_DATABASE_URL: &str =
    "postgres://easyremote:easyremote@127.0.0.1:55432/easyremote";

/// 迁移在编译期嵌入二进制，部署时不需要额外带 SQL 文件。
static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations");

/// 数据库错误：sqlx 失败一律折叠成 `InternalStorage`，原文只进日志（R5）。
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("postgres failure: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("{0}")]
    Domain(#[from] EasyRemoteError),
}

impl DbError {
    /// 折叠成对外错误：客户端只看到稳定的码与文案，SQL 文本进日志。
    pub fn into_domain(self) -> EasyRemoteError {
        match self {
            DbError::Domain(err) => err,
            DbError::Sqlx(err) => {
                tracing::error!(error = %err, "database operation failed");
                EasyRemoteError::new(ErrorCode::InternalStorage, "database operation failed")
            }
        }
    }
}

impl From<DbError> for EasyRemoteError {
    fn from(value: DbError) -> Self {
        value.into_domain()
    }
}

/// 连接池句柄；Clone 只是克隆池的引用计数。
#[derive(Clone)]
pub struct Db {
    pool: PgPool,
    location: String,
}

/// 跑迁移，失败重试一次。
///
/// 为什么重试：并行测试会同时给不同 schema 建表，Postgres 的 DDL 锁竞争会让某一次
/// 迁移超时（实测偶发）。重试一次能消掉这类假红；两次都失败才说明真有问题。
async fn run_migrations(pool: &PgPool) -> Result<(), EasyRemoteError> {
    for attempt in 1..=2 {
        match MIGRATOR.run(pool).await {
            Ok(()) => return Ok(()),
            Err(err) if attempt == 1 => {
                tracing::warn!(error = %err, "database migration failed, retrying once");
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            Err(err) => {
                tracing::error!(error = %err, "database migration failed");
                return Err(EasyRemoteError::new(
                    ErrorCode::InternalStorage,
                    "database migration failed",
                ));
            }
        }
    }
    Ok(())
}

impl Db {
    /// 连接数据库并执行迁移。连接失败即启动失败（不允许半可用状态）。
    pub async fn connect(database_url: &str) -> Result<Self, EasyRemoteError> {
        let pool = PgPoolOptions::new()
            .max_connections(16)
            .acquire_timeout(Duration::from_secs(5))
            .connect(database_url)
            .await
            .map_err(map_connect_error)?;
        run_migrations(&pool).await?;
        Ok(Self {
            pool,
            location: sanitize_url(database_url),
        })
    }

    /// 测试用连接：每个测试一个独立 schema，互不污染。
    ///
    /// 依赖 `ER_TEST_DATABASE_URL`（默认指向 dev compose 的库）；连不上就让测试失败，
    /// 不静默跳过——否则「测试通过」会变成谎话。
    pub async fn for_test() -> Result<Self, EasyRemoteError> {
        let schema = format!(
            "t_{}",
            er_core::ids::Id128::generate()
                .encode()
                .to_ascii_lowercase()
        );
        Self::for_test_in(&schema).await
    }

    /// 测试用连接，但共享指定 schema（多副本测试需要两个 AppState 看同一份数据）。
    pub async fn for_test_in(schema: &str) -> Result<Self, EasyRemoteError> {
        let base = std::env::var("ER_TEST_DATABASE_URL")
            .unwrap_or_else(|_| DEFAULT_TEST_DATABASE_URL.to_string());
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(Duration::from_secs(5))
            .connect(&base)
            .await
            .map_err(map_connect_error)?;
        sqlx::query(&format!("CREATE SCHEMA IF NOT EXISTS \"{schema}\""))
            .execute(&admin)
            .await
            .map_err(map_connect_error)?;
        admin.close().await;

        let options = PgConnectOptions::from_str(&base)
            .map_err(map_connect_error)?
            .options([("search_path", schema)]);
        let pool = PgPoolOptions::new()
            .max_connections(5)
            .acquire_timeout(Duration::from_secs(5))
            .connect_with(options)
            .await
            .map_err(map_connect_error)?;
        MIGRATOR.run(&pool).await.map_err(|err| {
            tracing::error!(error = %err, "test schema migration failed");
            EasyRemoteError::new(ErrorCode::InternalStorage, "database migration failed")
        })?;
        Ok(Self {
            pool,
            location: format!("test schema {schema}"),
        })
    }

    /// 查询函数用的连接池。
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// 健康检查用的可展示位置（不含口令）。
    pub fn location(&self) -> &str {
        &self.location
    }

    /// 探活：连接池还能不能跑一条最简单的查询。
    pub async fn ping(&self) -> Result<(), EasyRemoteError> {
        sqlx::query("SELECT 1")
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(|err| {
                tracing::error!(error = %err, "database ping failed");
                EasyRemoteError::new(ErrorCode::InternalStorage, "database unavailable")
            })
    }
}

fn map_connect_error(err: sqlx::Error) -> EasyRemoteError {
    // sqlx 的 Display 经常把连接串原样带出来（含口令）。日志里只留脱敏版本（R5）。
    tracing::error!(
        error = %crate::util::redact_url_credentials(&err.to_string()),
        "database connection failed"
    );
    EasyRemoteError::new(ErrorCode::InternalStorage, "cannot open database")
}

/// 去掉连接串里的口令，只留 `user@host/db`，用于日志与健康检查。
fn sanitize_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return "<database>".to_string();
    };
    let rest = match rest.split_once('@') {
        Some((credentials, tail)) => {
            let user = credentials.split(':').next().unwrap_or("");
            format!("{user}@{tail}")
        }
        None => rest.to_string(),
    };
    format!("{scheme}://{rest}")
}

#[cfg(test)]
mod redaction_tests {
    use crate::util::redact_url_credentials as redact_db_error;

    #[test]
    fn redaction_removes_the_password_from_sqlx_messages() {
        // 这就是 sqlx 连接失败时常见的文本形状。
        let raw =
            "error connecting to server: postgres://app:Sup3rSecret@db.internal:5432/easyremote";
        let redacted = redact_db_error(raw);
        assert!(
            !redacted.contains("Sup3rSecret"),
            "password must never survive redaction: {redacted}"
        );
        assert!(
            redacted.contains("postgres://app@db.internal:5432/easyremote"),
            "{redacted}"
        );
    }

    #[test]
    fn redaction_keeps_messages_without_credentials() {
        assert_eq!(redact_db_error("connection refused"), "connection refused");
        // 没有口令的用户名形式不该被破坏。
        assert_eq!(
            redact_db_error("postgres://app@host/db"),
            "postgres://app@host/db"
        );
    }

    #[test]
    fn redaction_handles_multiple_urls() {
        let raw = "tried postgres://a:one@h1/d and postgres://b:two@h2/d";
        let redacted = redact_db_error(raw);
        assert!(!redacted.contains("one"), "{redacted}");
        assert!(!redacted.contains("two"), "{redacted}");
        assert!(redacted.contains("postgres://a@h1/d"), "{redacted}");
        assert!(redacted.contains("postgres://b@h2/d"), "{redacted}");
    }
}
