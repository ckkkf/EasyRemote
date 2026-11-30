//! Token-bucket rate limiting for injected input.
//!
//! A misbehaving or hostile controller must not be able to flood the host with
//! events (each one is a syscall). The bucket is refilled from a monotonic
//! clock; production callers use [RateLimiter::try_acquire], tests pass an
//! explicit instant so the behaviour is deterministic.

use std::time::{Duration, Instant};

/// Rate-limit configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimitPolicy {
    /// Sustained events per second; 0 disables the limit.
    pub events_per_second: u32,
    /// Maximum burst accepted after an idle period.
    pub burst: u32,
}

impl Default for RateLimitPolicy {
    fn default() -> Self {
        Self {
            events_per_second: 1_000,
            burst: 250,
        }
    }
}

impl RateLimitPolicy {
    pub const fn unlimited() -> Self {
        Self {
            events_per_second: 0,
            burst: 0,
        }
    }

    pub const fn new(events_per_second: u32, burst: u32) -> Self {
        Self {
            events_per_second,
            burst,
        }
    }

    pub const fn is_unlimited(&self) -> bool {
        self.events_per_second == 0
    }
}

/// Token bucket.
#[derive(Debug, Clone)]
pub struct RateLimiter {
    policy: RateLimitPolicy,
    capacity: f64,
    tokens: f64,
    last_refill: Instant,
    rejected: u64,
}

impl RateLimiter {
    pub fn new(policy: RateLimitPolicy) -> Self {
        let capacity = if policy.is_unlimited() {
            0.0
        } else {
            policy.burst.max(1) as f64
        };
        Self {
            policy,
            capacity,
            tokens: capacity,
            last_refill: Instant::now(),
            rejected: 0,
        }
    }

    pub fn policy(&self) -> RateLimitPolicy {
        self.policy
    }

    pub fn rejected(&self) -> u64 {
        self.rejected
    }

    /// Consume one token now; returns false when the caller must drop the event.
    pub fn try_acquire(&mut self) -> bool {
        self.try_acquire_at(Instant::now())
    }

    /// Consume one token at an explicit instant (tests, batch replay).
    pub fn try_acquire_at(&mut self, now: Instant) -> bool {
        if self.policy.is_unlimited() {
            return true;
        }
        self.refill(now);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            self.rejected += 1;
            false
        }
    }

    fn refill(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.last_refill);
        if elapsed.is_zero() {
            return;
        }
        self.last_refill = now;
        let gained = elapsed.as_secs_f64() * self.policy.events_per_second as f64;
        self.tokens = (self.tokens + gained).min(self.capacity);
    }

    /// Time until one token is available again (zero when one is ready).
    pub fn time_until_available(&self) -> Duration {
        if self.policy.is_unlimited() || self.tokens >= 1.0 {
            return Duration::ZERO;
        }
        let missing = 1.0 - self.tokens;
        let seconds = missing / self.policy.events_per_second as f64;
        Duration::from_secs_f64(seconds.max(0.0))
    }

    /// 当前可用令牌数（诊断用）。
    ///
    /// **没有调用方**：限流本身走 [Self::try_acquire]，这里只是给「为什么被限」
    /// 提供读数。留着是因为排查输入卡顿时，光看 `rejected` 计数说不出「还剩几个」。
    pub fn available_tokens(&self) -> f64 {
        self.tokens
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn burst_is_consumed_then_rejected() {
        let start = Instant::now();
        let mut limiter = RateLimiter::new(RateLimitPolicy::new(100, 5));
        for _ in 0..5 {
            assert!(limiter.try_acquire_at(start));
        }
        assert!(!limiter.try_acquire_at(start));
        assert_eq!(limiter.rejected(), 1);
    }

    #[test]
    fn tokens_refill_over_time() {
        let mut limiter = RateLimiter::new(RateLimitPolicy::new(100, 2));
        // The bucket starts full; use instants after construction so the
        // elapsed-time computation is monotonic.
        let start = Instant::now();
        assert!(limiter.try_acquire_at(start));
        assert!(limiter.try_acquire_at(start));
        assert!(!limiter.try_acquire_at(start));
        // 25 ms at 100 events/s refills 2.5 tokens, capped at the burst of 2.
        let later = start + Duration::from_millis(25);
        assert!(limiter.try_acquire_at(later));
        assert!(limiter.try_acquire_at(later));
        assert!(!limiter.try_acquire_at(later));
    }

    #[test]
    fn bucket_never_exceeds_capacity() {
        let start = Instant::now();
        let mut limiter = RateLimiter::new(RateLimitPolicy::new(10, 3));
        for _ in 0..3 {
            assert!(limiter.try_acquire_at(start));
        }
        // A long idle period must not accumulate more than the burst.
        limiter.try_acquire_at(start + Duration::from_secs(60));
        assert!(limiter.available_tokens() <= 2.0);
    }

    #[test]
    fn unlimited_policy_never_rejects() {
        let start = Instant::now();
        let mut limiter = RateLimiter::new(RateLimitPolicy::unlimited());
        for _ in 0..10_000 {
            assert!(limiter.try_acquire_at(start));
        }
        assert_eq!(limiter.rejected(), 0);
        assert_eq!(limiter.time_until_available(), Duration::ZERO);
    }

    #[test]
    fn wait_time_is_reported() {
        let start = Instant::now();
        let mut limiter = RateLimiter::new(RateLimitPolicy::new(10, 1));
        assert!(limiter.try_acquire_at(start));
        let wait = limiter.time_until_available();
        assert!(wait >= Duration::from_millis(99) && wait <= Duration::from_millis(101));
    }
}
