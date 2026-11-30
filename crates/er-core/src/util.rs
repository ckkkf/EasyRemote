//! Small shared helpers that must have exactly one implementation (R6).
//!
//! 这里只放「多个 crate 都需要、且写第二遍就会写错」的工具函数。

/// 常数时间比较两个字节串。
///
/// 用于令牌、票据、MAC 的比较：先比长度（长度不是秘密），再逐字节异或累积，
/// 不提前返回，避免通过耗时差异泄露匹配前缀长度。
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_content_and_length() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
        assert!(constant_time_eq(b"", b""));
    }
}
