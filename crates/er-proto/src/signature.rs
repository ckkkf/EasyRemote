//! 请求签名（P2-T6 / ADR-0012）——**客户端与服务端共用同一份实现**。
//!
//! ```text
//! X-ER-Signature: v1.<device_id>.<ts_ms>.<nonce>.<hex_hmac>
//! 待签串:        <METHOD>\n<PATH>\n<sha256(body)>\n<ts_ms>\n<nonce>
//! ```
//!
//! 为什么放在 `er-proto` 而不是服务端：签名是**两端协议**。以前这套逻辑只在
//! `er-server` 里，客户端根本没法用（也没用），于是 `require_signature` 成了一个
//! 「打开就坏」的开关。放在这里，服务端验签与客户端签名引用的是同一段代码，
//! 不会出现「两边各写一遍、对不上」的情况（R6）。
//!
//! 校验（时间窗 + nonce 去重）需要 Redis，留在服务端；这里只放**纯计算**。

use er_core::error::{EasyRemoteError, ErrorCode, Result};

/// 设备令牌的前缀（`erd_...`）。
///
/// 两端都要用它：服务端据此判断「这次请求要不要验签」，
/// 客户端据此判断「这次请求要不要签」。写在协议层免得两边各写一个字符串。
pub const DEVICE_TOKEN_PREFIX: &str = "erd";

/// 签名头。
pub const SIGNATURE_HEADER: &str = "x-er-signature";
/// 设备指纹头。
pub const FINGERPRINT_HEADER: &str = "x-er-device-fingerprint";
/// 允许的时间偏差。
pub const MAX_SKEW_MS: i64 = 60_000;
/// nonce 去重窗口（服务端用）。
pub const NONCE_TTL_SECS: u64 = 120;
/// 参与签名的请求体上限。
pub const MAX_SIGNED_BODY: usize = 1024 * 1024;

/// 待签串。
///
/// 五个字段用 `\n` 连接。**各字段都不能含 `\n`**，否则不同组合能拼出同一个待签串
/// ——这是签名方案的经典坑（拼接歧义）。nonce 由 `parse_header` 卡死字符集，
/// method/path 来自 HTTP 本身，body 进的是它的 sha256（定长十六进制）。
pub fn canonical(method: &str, path: &str, body_hash_hex: &str, ts_ms: i64, nonce: &str) -> String {
    format!("{method}\n{path}\n{body_hash_hex}\n{ts_ms}\n{nonce}")
}

/// 生成签名头的值（客户端用）。
pub fn sign(
    signing_key: &str,
    device_id: &str,
    method: &str,
    path: &str,
    body: &[u8],
    ts_ms: i64,
    nonce: &str,
) -> String {
    let digest = sha256_hex(body);
    let mac = hmac_sha256(
        signing_key.as_bytes(),
        canonical(method, path, &digest, ts_ms, nonce).as_bytes(),
    );
    format!("v1.{device_id}.{ts_ms}.{nonce}.{}", hex::encode(mac))
}

/// 解析后的签名头。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSignature {
    pub device_id: String,
    pub ts_ms: i64,
    pub nonce: String,
    pub mac: Vec<u8>,
}

/// 解析签名头；任何格式问题都折叠成 ER-1011。
pub fn parse_header(raw: &str) -> Result<ParsedSignature> {
    let mut parts = raw.split('.');
    let (Some("v1"), Some(device_id), Some(ts), Some(nonce), Some(mac), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err(invalid("signature header is malformed"));
    };
    let ts_ms: i64 = ts
        .parse()
        .map_err(|_| invalid("signature timestamp is malformed"))?;
    if !is_safe_nonce(nonce) {
        return Err(invalid("signature nonce is malformed"));
    }
    let mac = hex::decode(mac).map_err(|_| invalid("signature mac is malformed"))?;
    if mac.len() != 32 {
        return Err(invalid("signature mac is malformed"));
    }
    Ok(ParsedSignature {
        device_id: device_id.to_string(),
        ts_ms,
        nonce: nonce.to_string(),
        mac,
    })
}

/// nonce 的字符集与长度。
fn is_safe_nonce(nonce: &str) -> bool {
    (8..=64).contains(&nonce.len())
        && nonce
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// 设备指纹：公钥字节的 sha256 前 16 个十六进制字符。
///
/// **两端必须算出同一个值**：服务端注册时算一次存库，客户端之后每个请求都带它。
/// 所以算法放在协议层，不各写一遍。
///
/// `public_key_b64` 是设备注册时上报的 base64url 公钥；解不开就报配置错误。
pub fn fingerprint_of_public_key(public_key_b64: &str) -> Result<String> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(public_key_b64.trim_end_matches('='))
        .map_err(|_| {
            EasyRemoteError::new(
                ErrorCode::RequestInvalid,
                "device public key is not valid base64url",
            )
        })?;
    let digest = sha256_hex(&bytes);
    Ok(digest[..16].to_string())
}

/// 生成一个够随机的 nonce（客户端用）。
///
/// 32 个十六进制字符 = 16 字节随机，落在 `is_safe_nonce` 允许的字符集内。
pub fn fresh_nonce() -> String {
    let raw = er_core::ids::Id128::generate().encode();
    hex::encode(&raw.as_bytes()[..16])
}

fn invalid(message: &str) -> EasyRemoteError {
    EasyRemoteError::new(ErrorCode::AuthSignatureInvalid, message)
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn hmac_sha256(key: &[u8], message: &[u8]) -> Vec<u8> {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(message);
    mac.finalize().into_bytes().to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "sk_test_0123456789abcdef";

    /// 客户端签的头，服务端解析得出来——这是两端共用的最小保证。
    #[test]
    fn a_signed_header_round_trips_through_the_parser() {
        let raw = sign(
            KEY,
            "dev_abc",
            "GET",
            "/api/v1/devices",
            b"",
            1_700_000_000_000,
            "nonce1234",
        );
        let parsed = parse_header(&raw).expect("parse");
        assert_eq!(parsed.device_id, "dev_abc");
        assert_eq!(parsed.ts_ms, 1_700_000_000_000);
        assert_eq!(parsed.nonce, "nonce1234");
        assert_eq!(parsed.mac.len(), 32);
    }

    /// 服务端重算 MAC 必须与客户端签的一致（同一个 canonical 串）。
    #[test]
    fn both_sides_compute_the_same_mac() {
        let body = br#"{"name":"x"}"#;
        let raw = sign(
            KEY,
            "dev_abc",
            "POST",
            "/api/v1/devices",
            body,
            42,
            "nonce1234",
        );
        let parsed = parse_header(&raw).expect("parse");
        let expected = hmac_sha256(
            KEY.as_bytes(),
            canonical(
                "POST",
                "/api/v1/devices",
                &sha256_hex(body),
                42,
                "nonce1234",
            )
            .as_bytes(),
        );
        assert_eq!(parsed.mac, expected);
    }

    /// 改了请求体，MAC 必须变——否则签名没覆盖 body。
    #[test]
    fn a_different_body_produces_a_different_mac() {
        let a = sign(KEY, "d", "POST", "/p", b"one", 1, "nonce1234");
        let b = sign(KEY, "d", "POST", "/p", b"two", 1, "nonce1234");
        assert_ne!(
            parse_header(&a).unwrap().mac,
            parse_header(&b).unwrap().mac,
            "签名必须覆盖请求体"
        );
    }

    /// nonce 里出现 `\n` 会造成拼接歧义，必须拒。
    #[test]
    fn a_nonce_with_a_newline_is_rejected() {
        let raw = format!("v1.dev.1.{}bad.{}", "nonce\n", "00".repeat(32));
        assert!(parse_header(&raw).is_err());
    }

    /// 同一把公钥算两次必须一样，不同公钥必须不同——这是「指纹」的全部要求。
    #[test]
    fn the_fingerprint_is_stable_and_key_specific() {
        let key_a = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let key_b = "BAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let a = fingerprint_of_public_key(key_a).expect("a");
        let b = fingerprint_of_public_key(key_b).expect("b");
        assert_eq!(a, fingerprint_of_public_key(key_a).expect("a again"));
        assert_ne!(a, b);
        assert_eq!(a.len(), 16, "指纹是 sha256 的前 16 个十六进制字符");
    }

    /// 公钥不是合法 base64url 时要报错，不能返回一个「看起来能用」的指纹。
    #[test]
    fn an_invalid_public_key_has_no_fingerprint() {
        assert!(fingerprint_of_public_key("not base64!!").is_err());
    }

    #[test]
    fn fresh_nonces_are_safe_and_distinct() {
        let a = fresh_nonce();
        let b = fresh_nonce();
        assert_ne!(a, b);
        assert!(is_safe_nonce(&a), "生成的 nonce 必须过得了自己的校验：{a}");
    }
}
