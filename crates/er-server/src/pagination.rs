//! 游标分页（R8.2）。
//!
//! 游标是 `(created_at, id)` 的不透明编码：客户端只负责原样回传，不解析。
//! 这样翻页不会因为新数据插入而重复或漏行（offset 分页做不到）。

use base64::Engine;
use er_core::error::{EasyRemoteError, ErrorCode, Result};

/// 默认页大小。
pub const DEFAULT_LIMIT: u32 = 20;
/// 单页上限；超过直接拒绝，不静默截断。
pub const MAX_LIMIT: u32 = 100;

/// 一页的起点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    pub created_at: i64,
    pub id: String,
}

/// 解析请求里的 limit：缺省 20，超过 100 直接 400。
pub fn limit_or_default(raw: Option<u32>) -> Result<u32> {
    match raw {
        None => Ok(DEFAULT_LIMIT),
        Some(0) => Err(EasyRemoteError::new(
            ErrorCode::RequestInvalid,
            "limit must be greater than zero",
        )),
        Some(value) if value > MAX_LIMIT => Err(EasyRemoteError::new(
            ErrorCode::RequestInvalid,
            format!("limit must not exceed {MAX_LIMIT}"),
        )),
        Some(value) => Ok(value),
    }
}

/// 编码游标：`base64url("{created_at}:{id}")`。
pub fn encode(created_at: i64, id: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(format!("{created_at}:{id}"))
}

/// 解码游标；格式不对返回 400，而不是静默从第一页开始。
pub fn decode(raw: &str) -> Result<Cursor> {
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(raw)
        .map_err(|_| EasyRemoteError::new(ErrorCode::RequestInvalid, "cursor is malformed"))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| EasyRemoteError::new(ErrorCode::RequestInvalid, "cursor is malformed"))?;
    let (created_at, id) = text
        .split_once(':')
        .ok_or_else(|| EasyRemoteError::new(ErrorCode::RequestInvalid, "cursor is malformed"))?;
    let created_at: i64 = created_at
        .parse()
        .map_err(|_| EasyRemoteError::new(ErrorCode::RequestInvalid, "cursor is malformed"))?;
    if id.is_empty() || id.len() > 64 {
        return Err(EasyRemoteError::new(
            ErrorCode::RequestInvalid,
            "cursor is malformed",
        ));
    }
    Ok(Cursor {
        created_at,
        id: id.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_round_trips() {
        let cursor = encode(1_700_000_000_123, "dev_ABC");
        let back = decode(&cursor).expect("decode");
        assert_eq!(back.created_at, 1_700_000_000_123);
        assert_eq!(back.id, "dev_ABC");
    }

    /// id 里带冒号也要能还原：解码只按**第一个**冒号切。
    #[test]
    fn an_id_containing_a_colon_still_round_trips() {
        let cursor = encode(42, "dev:with:colons");
        let back = decode(&cursor).expect("decode");
        assert_eq!(back.created_at, 42);
        assert_eq!(back.id, "dev:with:colons");
    }

    /// 负时间戳与 0 都能编码（列表里出现过就说明数据有问题，但不该在这里崩）。
    #[test]
    fn zero_and_negative_timestamps_round_trip() {
        for value in [0i64, -1, i64::MIN] {
            let back = decode(&encode(value, "dev_x")).expect("decode");
            assert_eq!(back.created_at, value);
        }
    }

    /// 超长 id 直接拒绝：游标是客户端可控输入，不能让它把内存撑大。
    #[test]
    fn an_oversized_id_is_rejected() {
        let long = "x".repeat(65);
        let cursor = encode(1, &long);
        assert!(
            decode(&cursor).is_err(),
            "id longer than 64 must be rejected"
        );
        let ok = "x".repeat(64);
        assert!(decode(&encode(1, &ok)).is_ok());
    }

    #[test]
    fn malformed_cursors_are_rejected() {
        assert!(decode("").is_err());
        assert!(decode("!!!").is_err());
        assert!(
            decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD.encode("no-colon")).is_err()
        );
        assert!(decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD.encode("12:")).is_err());
    }

    #[test]
    fn limits_are_bounded() {
        assert_eq!(limit_or_default(None).unwrap(), DEFAULT_LIMIT);
        assert_eq!(limit_or_default(Some(100)).unwrap(), 100);
        assert!(limit_or_default(Some(0)).is_err());
        assert!(limit_or_default(Some(101)).is_err());
    }
}
