//! 固定窗口限流（Redis INCR + TTL）。
//!
//! 为什么是固定窗口而不是令牌桶：登录/验证码这类场景只需要「一分钟内最多 N 次」，
//! 固定窗口实现最简单、跨副本天然一致（Redis 原子 INCR），代价只是窗口边界的突发。
//!
//! 键由 [crate::redis_keys] 生成，窗口 TTL 与配置一致（R9）。

use crate::redis::Redis;
use crate::state::AppState;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use std::time::Duration;

/// 记一次并检查是否超限。
///
/// 超限返回 ER-1005，detail 里带 retry_after=（响应体白名单允许该字段）。
pub async fn hit(state: &AppState, key: &str, limit: u32, window: Duration) -> Result<()> {
    hit_redis(&state.redis, key, limit, window).await
}

/// 限流内核：只依赖 Redis，便于直接单测边界（第 N 次放行、第 N+1 次拒绝）。
async fn hit_redis(redis: &Redis, key: &str, limit: u32, window: Duration) -> Result<()> {
    let count = redis.incr_with_ttl(key, window).await?;
    if count > i64::from(limit) {
        return Err(EasyRemoteError::new(
            ErrorCode::AuthRateLimited,
            "too many attempts; try again later",
        )
        .with_detail(format!("retry_after={}", window.as_secs())));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_url() -> String {
        std::env::var("ER_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379".to_string())
    }

    fn unique_key(tag: &str) -> String {
        format!(
            "er:test:ratelimit:{}:{}",
            tag,
            er_core::ids::Id128::generate().encode()
        )
    }

    /// 边界必须精确：第 N 次放行，第 N+1 次拒绝。
    /// 差一位的限流等于没限流（少一次）或者把正常用户挡住（多一次）。
    #[tokio::test]
    async fn the_nth_attempt_passes_and_the_next_is_rejected() {
        let redis = Redis::connect(&test_url()).await.expect("redis");
        let key = unique_key("boundary");
        let window = Duration::from_secs(60);
        for attempt in 1..=3 {
            hit_redis(&redis, &key, 3, window)
                .await
                .unwrap_or_else(|e| panic!("attempt {attempt} should pass: {e:?}"));
        }
        let err = hit_redis(&redis, &key, 3, window)
            .await
            .expect_err("the 4th attempt must be rejected");
        assert_eq!(err.code, ErrorCode::AuthRateLimited);
        assert_eq!(err.detail.as_deref(), Some("retry_after=60"));
    }

    /// 窗口过期后计数要归零——否则用户被永久锁死。
    #[tokio::test]
    async fn the_window_expiry_resets_the_counter() {
        let redis = Redis::connect(&test_url()).await.expect("redis");
        let key = unique_key("expiry");
        let window = Duration::from_secs(1);
        hit_redis(&redis, &key, 1, window).await.expect("first");
        hit_redis(&redis, &key, 1, window)
            .await
            .expect_err("second within the window must be rejected");
        tokio::time::sleep(Duration::from_millis(1200)).await;
        hit_redis(&redis, &key, 1, window)
            .await
            .expect("after the window the counter must reset");
    }

    /// TTL 只在第一次设置：每次请求都续期会让窗口永不结束。
    #[tokio::test]
    async fn later_attempts_do_not_extend_the_window() {
        let redis = Redis::connect(&test_url()).await.expect("redis");
        let key = unique_key("ttl");
        hit_redis(&redis, &key, 100, Duration::from_secs(2))
            .await
            .expect("first");
        tokio::time::sleep(Duration::from_millis(700)).await;
        hit_redis(&redis, &key, 100, Duration::from_secs(2))
            .await
            .expect("second");
        tokio::time::sleep(Duration::from_millis(1500)).await;
        // 距首次已经 2.2s：TTL 若被续期，键还活着；没续期就该已经消失。
        let count = redis
            .incr_with_ttl(&key, Duration::from_secs(2))
            .await
            .expect("incr");
        assert_eq!(
            count, 1,
            "the window must not be extended by later attempts"
        );
    }

    #[test]
    fn detail_carries_retry_after() {
        // 只验证 detail 的形态能被响应体白名单放行（实际计数在集成测试里跑）。
        let err = EasyRemoteError::new(ErrorCode::AuthRateLimited, "slow down")
            .with_detail(format!("retry_after={}", 60));
        assert!(err.detail.as_deref().unwrap().starts_with("retry_after="));
    }
}
