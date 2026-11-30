//! 请求签名的**服务端校验**（P2-T6 / ADR-0012）。
//!
//! 纯计算部分（待签串、签、解析头、常量）在 [`er_proto::signature`]——
//! 客户端签名与服务端验签必须引用同一份实现，否则两边一改就对不上。
//! 这里只留需要 Redis 的那一步：时间窗 + HMAC + nonce 去重。

use crate::state::AppState;
use crate::util::{constant_time_eq, hmac_sha256, now_ms, sha256_hex};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use std::time::Duration;

pub use er_proto::signature::{
    canonical, parse_header, sign, ParsedSignature, FINGERPRINT_HEADER, MAX_SIGNED_BODY,
    MAX_SKEW_MS, SIGNATURE_HEADER,
};

/// nonce 去重窗口。
pub const NONCE_TTL: Duration = Duration::from_secs(er_proto::signature::NONCE_TTL_SECS);

/// 校验签名：时间窗 → HMAC → nonce 去重。
pub async fn verify(
    state: &AppState,
    signing_key: &str,
    parsed: &ParsedSignature,
    method: &str,
    path: &str,
    body: &[u8],
) -> Result<()> {
    let now = now_ms();
    if (now - parsed.ts_ms).abs() > MAX_SKEW_MS {
        return Err(invalid("signature timestamp is outside the allowed window"));
    }
    let digest = sha256_hex(body);
    let expected = hmac_sha256(
        signing_key.as_bytes(),
        canonical(method, path, &digest, parsed.ts_ms, &parsed.nonce).as_bytes(),
    );
    if !constant_time_eq(&expected, &parsed.mac) {
        return Err(invalid("signature does not match the request"));
    }
    // nonce 一次性：SET NX PX，已存在说明是重放。
    let key = crate::redis_keys::signature_nonce(&parsed.device_id, &parsed.nonce);
    let fresh = state.redis.set_nx(&key, NONCE_TTL).await?;
    if !fresh {
        return Err(invalid("signature nonce was already used"));
    }
    Ok(())
}

fn invalid(message: &str) -> EasyRemoteError {
    EasyRemoteError::new(ErrorCode::AuthSignatureInvalid, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_is_stable_and_ordered() {
        let text = canonical(
            "POST",
            "/api/v1/devices",
            "abc",
            1_700_000_000_000,
            "nonce123",
        );
        assert_eq!(text, "POST\n/api/v1/devices\nabc\n1700000000000\nnonce123");
    }

    #[test]
    fn sign_round_trips_through_the_header() {
        let value = sign(
            "secret",
            "dev_1",
            "GET",
            "/api/v1/me",
            b"",
            1_700_000_000_000,
            "nonce1234",
        );
        let parsed = parse_header(&value).expect("parse");
        assert_eq!(parsed.device_id, "dev_1");
        assert_eq!(parsed.ts_ms, 1_700_000_000_000);
        assert_eq!(parsed.nonce, "nonce1234");
        assert_eq!(parsed.mac.len(), 32);
    }

    /// 待签串的字段边界不能被注入：nonce 里塞换行必须被拒。
    #[test]
    fn a_nonce_with_a_newline_is_rejected() {
        // 这一串如果不拦，canonical 会变成 "...\n<ts>\na\nb"，
        // 与另一组字段拼出的串重合。
        let raw = format!("v1.dev.1700000000000.a\nb.{:064x}", 1);
        assert!(
            parse_header(&raw).is_err(),
            "newline in nonce must be rejected"
        );
    }

    /// nonce 只收 [A-Za-z0-9_-]，其余字符一律拒。
    #[test]
    fn nonces_outside_the_safe_charset_are_rejected() {
        for nonce in ["has space", "has/slash", "has+plus", "中文中文中文中文"] {
            let raw = format!("v1.dev.1700000000000.{nonce}.{:064x}", 1);
            assert!(
                parse_header(&raw).is_err(),
                "nonce {nonce:?} must be rejected"
            );
        }
        for nonce in ["abcd1234", "ABC-def_9"] {
            let raw = format!("v1.dev.1700000000000.{nonce}.{:064x}", 1);
            assert!(
                parse_header(&raw).is_ok(),
                "nonce {nonce:?} must be accepted"
            );
        }
    }

    #[test]
    fn malformed_headers_are_rejected() {
        for raw in [
            "",
            "v1",
            "v1.dev.1",
            "v2.dev.1.nonce1234.00",
            "v1.dev.not-a-number.nonce1234.00",
            "v1.dev.1.short.00",
            "v1.dev.1.nonce1234.zz",
            "v1.dev.1.nonce1234.0011.extra",
        ] {
            assert!(parse_header(raw).is_err(), "{raw} must be rejected");
        }
    }
}
