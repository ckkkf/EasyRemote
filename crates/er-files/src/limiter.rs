//! Optional egress rate limiting.
//!
//! A pure rate gate (GCRA style): bytes are admitted at a fixed rate with no
//! burst credit, which keeps a saturating transfer from starving the control
//! channel. Waiting is done with \`tokio::time\`, so tests can run on a paused
//! clock.

use std::time::Duration;

#[derive(Debug)]
pub struct RateLimiter {
    rate_bps: u64,
    next_free_at: tokio::time::Instant,
}

impl RateLimiter {
    /// \`rate_bps\` of 0 disables throttling.
    pub fn new(rate_bps: u64) -> Self {
        Self {
            rate_bps,
            next_free_at: tokio::time::Instant::now(),
        }
    }

    pub fn rate_bps(&self) -> u64 {
        self.rate_bps
    }

    /// Admit \`bytes\`, sleeping if the budget is already spent.
    ///
    /// Returns the time the caller had to wait (zero when under budget).
    pub async fn consume(&mut self, bytes: u64) -> Duration {
        if self.rate_bps == 0 || bytes == 0 {
            return Duration::ZERO;
        }
        let now = tokio::time::Instant::now();
        let start = if self.next_free_at > now {
            self.next_free_at
        } else {
            now
        };
        let cost = Duration::from_secs_f64(bytes as f64 / self.rate_bps as f64);
        self.next_free_at = start + cost;
        if start > now {
            tokio::time::sleep_until(start).await;
            start - now
        } else {
            Duration::ZERO
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn throttles_to_configured_rate() {
        let mut limiter = RateLimiter::new(1_000_000);
        let start = tokio::time::Instant::now();
        let first = limiter.consume(500_000).await;
        assert_eq!(first, Duration::ZERO);
        let second = limiter.consume(500_000).await;
        assert!(second >= Duration::from_millis(400), "waited {second:?}");
        assert!(start.elapsed() >= Duration::from_millis(400));
    }

    #[tokio::test(start_paused = true)]
    async fn unlimited_is_a_noop() {
        let mut limiter = RateLimiter::new(0);
        let start = tokio::time::Instant::now();
        for _ in 0..100 {
            assert_eq!(limiter.consume(1_000_000).await, Duration::ZERO);
        }
        assert_eq!(start.elapsed(), Duration::ZERO);
    }
}
