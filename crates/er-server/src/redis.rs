//! Redis 连接与常用原语。
//!
//! 只暴露业务真正需要的操作：带 TTL 的写、读、删、集合、发布/订阅、分布式锁、
//! 计数限流。所有键都由 [crate::redis_keys] 生成，调用方不拼字符串（R9）。
//!
//! 边界：本模块不做业务判断；连接失败即启动失败（不允许「半可用」）。

use er_core::error::{EasyRemoteError, ErrorCode};
use redis::aio::ConnectionManager;
use redis::AsyncCommands;
use std::time::Duration;

/// 连接池化的 Redis 客户端；Clone 只是克隆 multiplexed 连接。
#[derive(Clone)]
pub struct Redis {
    conn: ConnectionManager,
    url: String,
}

impl Redis {
    /// 连接 Redis；连不上直接返回错误，由启动流程决定是否致命。
    pub async fn connect(url: &str) -> Result<Self, EasyRemoteError> {
        let client = redis::Client::open(url).map_err(map_redis_error)?;
        // 默认的 ConnectionManager 会无限重连：Redis 地址写错时启动会一直挂着。
        // 这里给连接与重试设上界，让「连不上」快速变成启动失败（P2 语义）。
        let config = redis::aio::ConnectionManagerConfig::new()
            .set_connection_timeout(Duration::from_secs(5))
            .set_response_timeout(Duration::from_secs(5))
            .set_number_of_retries(2);
        // 连接超时与重试还不够：ConnectionManager 在**首次连接**失败时可能继续重试，
        // 实测指向死端口时启动会挂住 60s+（P11-T9 故障演练发现）。
        // 这里再加一道总超时，让「连不上」在 10s 内变成启动失败。
        let conn = tokio::time::timeout(
            Duration::from_secs(10),
            ConnectionManager::new_with_config(client, config),
        )
        .await
        .map_err(|_| {
            EasyRemoteError::new(
                er_core::error::ErrorCode::InternalStorage,
                "redis connection timed out",
            )
        })?
        .map_err(map_redis_error)?;
        Ok(Self {
            conn,
            url: url.to_string(),
        })
    }

    /// 键是否存在（presence 用）。
    pub async fn exists(&self, key: &str) -> Result<bool, EasyRemoteError> {
        let mut conn = self.conn.clone();
        conn.exists(key).await.map_err(map_redis_error)
    }

    /// 打开一条独立的 pub/sub 连接（订阅端不能用多路复用的 ConnectionManager）。
    pub async fn pubsub(&self) -> Result<redis::aio::PubSub, EasyRemoteError> {
        let client = redis::Client::open(self.url.as_str()).map_err(map_redis_error)?;
        client.get_async_pubsub().await.map_err(map_redis_error)
    }

    /// 探活。
    pub async fn ping(&self) -> Result<(), EasyRemoteError> {
        let mut conn = self.conn.clone();
        redis::cmd("PING")
            .query_async::<String>(&mut conn)
            .await
            .map(|_| ())
            .map_err(map_redis_error)
    }

    /// 写入并设置 TTL（秒）。R9：除明确持久化的键，一律带 TTL。
    pub async fn set_ex(
        &self,
        key: &str,
        value: &str,
        ttl: Duration,
    ) -> Result<(), EasyRemoteError> {
        let mut conn = self.conn.clone();
        conn.set_ex::<_, _, ()>(key, value, ttl.as_secs().max(1))
            .await
            .map_err(map_redis_error)
    }

    pub async fn get(&self, key: &str) -> Result<Option<String>, EasyRemoteError> {
        let mut conn = self.conn.clone();
        conn.get(key).await.map_err(map_redis_error)
    }

    pub async fn del(&self, key: &str) -> Result<u64, EasyRemoteError> {
        let mut conn = self.conn.clone();
        conn.del(key).await.map_err(map_redis_error)
    }

    /// `SET key 1 NX PX ttl`：返回 true 表示这次写入成功（nonce 去重 / 锁）。
    pub async fn set_nx(&self, key: &str, ttl: Duration) -> Result<bool, EasyRemoteError> {
        let mut conn = self.conn.clone();
        let result: Option<String> = redis::cmd("SET")
            .arg(key)
            .arg("1")
            .arg("NX")
            .arg("PX")
            .arg(ttl.as_millis().max(1) as u64)
            .query_async(&mut conn)
            .await
            .map_err(map_redis_error)?;
        Ok(result.is_some())
    }

    /// 读取并删除（一次性令牌用；GETDEL 需要 Redis 6.2+）。
    pub async fn take(&self, key: &str) -> Result<Option<String>, EasyRemoteError> {
        let mut conn = self.conn.clone();
        redis::cmd("GETDEL")
            .arg(key)
            .query_async(&mut conn)
            .await
            .map_err(map_redis_error)
    }

    /// 续期；键不存在时返回 false。
    pub async fn expire(&self, key: &str, ttl: Duration) -> Result<bool, EasyRemoteError> {
        let mut conn = self.conn.clone();
        conn.expire::<_, bool>(key, ttl.as_secs().max(1) as i64)
            .await
            .map_err(map_redis_error)
    }

    /// 分布式锁：SET key 1 NX PX ttl。返回 true 表示拿到锁。
    pub async fn acquire_lock(&self, key: &str, ttl: Duration) -> Result<bool, EasyRemoteError> {
        let mut conn = self.conn.clone();
        let result: Option<String> = redis::cmd("SET")
            .arg(key)
            .arg("1")
            .arg("NX")
            .arg("PX")
            .arg(ttl.as_millis().max(1) as u64)
            .query_async(&mut conn)
            .await
            .map_err(map_redis_error)?;
        Ok(result.is_some())
    }

    /// 集合写入 + 续期（presence 用）。
    pub async fn sadd(
        &self,
        key: &str,
        member: &str,
        ttl: Duration,
    ) -> Result<(), EasyRemoteError> {
        let mut conn = self.conn.clone();
        let _: i64 = conn.sadd(key, member).await.map_err(map_redis_error)?;
        let _: bool = conn
            .expire::<_, bool>(key, ttl.as_secs().max(1) as i64)
            .await
            .map_err(map_redis_error)?;
        Ok(())
    }

    pub async fn srem(&self, key: &str, member: &str) -> Result<u64, EasyRemoteError> {
        let mut conn = self.conn.clone();
        conn.srem(key, member).await.map_err(map_redis_error)
    }

    pub async fn smembers(&self, key: &str) -> Result<Vec<String>, EasyRemoteError> {
        let mut conn = self.conn.clone();
        conn.smembers(key).await.map_err(map_redis_error)
    }

    /// 跨副本扇出。
    pub async fn publish(&self, channel: &str, payload: &str) -> Result<(), EasyRemoteError> {
        let mut conn = self.conn.clone();
        let _: i64 = conn
            .publish(channel, payload)
            .await
            .map_err(map_redis_error)?;
        Ok(())
    }

    /// 计数限流原语：INCR + 首次设置 TTL，返回当前窗口计数。
    pub async fn incr_with_ttl(&self, key: &str, ttl: Duration) -> Result<i64, EasyRemoteError> {
        let mut conn = self.conn.clone();
        let count: i64 = conn.incr(key, 1).await.map_err(map_redis_error)?;
        if count == 1 {
            let _: bool = conn
                .expire::<_, bool>(key, ttl.as_secs().max(1) as i64)
                .await
                .map_err(map_redis_error)?;
        }
        Ok(count)
    }
}

fn map_redis_error(err: redis::RedisError) -> EasyRemoteError {
    // 与数据库同理：RedisError 的 Display 可能带连接串（含口令）。
    tracing::error!(
        error = %crate::util::redact_url_credentials(&err.to_string()),
        "redis operation failed"
    );
    EasyRemoteError::new(ErrorCode::InternalStorage, "cache unavailable")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_url() -> String {
        std::env::var("ER_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379".to_string())
    }

    /// 发布/订阅的最小闭环：证明 on_message() 的用法是对的。
    #[tokio::test]
    async fn pubsub_round_trip() {
        let redis = Redis::connect(&test_url()).await.expect("redis");
        redis.ping().await.expect("ping");
        let mut pubsub = redis.pubsub().await.expect("pubsub");
        pubsub.psubscribe("er:test:*").await.expect("psubscribe");
        use futures_util::StreamExt;
        let mut stream = pubsub.on_message();
        redis
            .publish("er:test:chan", "hello")
            .await
            .expect("publish");
        let message = tokio::time::timeout(std::time::Duration::from_secs(3), stream.next())
            .await
            .expect("message timeout")
            .expect("stream ended");
        let payload: String = message.get_payload().expect("payload");
        assert_eq!(payload, "hello");
    }

    #[tokio::test]
    async fn key_primitives_round_trip() {
        let redis = Redis::connect(&test_url()).await.expect("redis");
        let key = format!("er:test:{}", er_core::ids::Id128::generate().encode());
        redis
            .set_ex(&key, "v", std::time::Duration::from_secs(5))
            .await
            .expect("set");
        assert_eq!(redis.get(&key).await.expect("get").as_deref(), Some("v"));
        assert!(redis.exists(&key).await.expect("exists"));
        // 锁用的是 SET NX：先清掉刚才写的键，再验证「第一次拿到、第二次拿不到」。
        let lock_key = format!("er:test:lock:{}", er_core::ids::Id128::generate().encode());
        assert!(redis
            .acquire_lock(&lock_key, std::time::Duration::from_secs(5))
            .await
            .expect("lock"));
        assert!(!redis
            .acquire_lock(&lock_key, std::time::Duration::from_secs(5))
            .await
            .expect("lock2"));
        let _ = redis.del(&lock_key).await;
        // 计数键必须是干净的整数键（INCR 不能作用在任意字符串上）。
        let counter_key = format!("er:test:count:{}", er_core::ids::Id128::generate().encode());
        assert_eq!(
            redis
                .incr_with_ttl(&counter_key, std::time::Duration::from_secs(5))
                .await
                .expect("incr"),
            1
        );
        assert_eq!(
            redis
                .incr_with_ttl(&counter_key, std::time::Duration::from_secs(5))
                .await
                .expect("incr2"),
            2
        );
        assert_eq!(redis.del(&key).await.expect("del"), 1);
        assert_eq!(redis.del(&counter_key).await.expect("del counter"), 1);
    }
}
