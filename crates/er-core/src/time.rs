//! Wall-clock time.
//!
//! 全仓唯一的时间入口（R6）：服务端、客户端、文件传输都从这里取时间，
//! 不允许各处各写一遍 `SystemTime::now()`。

use std::time::{SystemTime, UNIX_EPOCH};

/// 当前 Unix 毫秒时间戳。
///
/// 系统时钟早于 1970 时返回 0 而不是 panic：这属于不可能的边缘情况，
/// 保持进程存活比让服务端崩掉更有价值。
pub fn now_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(delta) => i64::try_from(delta.as_millis()).unwrap_or(i64::MAX),
        Err(_) => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_are_monotonic_and_positive() {
        let first = now_ms();
        assert!(first > 0);
        let second = now_ms();
        assert!(second >= first);
    }
}
