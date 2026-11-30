//! 会话级数据通道令牌（P9-T2）。
//!
//! 放在 `er-proto` 而不是服务端：**签名方（控制面）与验签方（被控端数据服务）
//! 必须用同一份实现**，否则格式一漂移就是「令牌明明是对的却验不过」。
//!
//! GameStream 协议不含文件与剪贴板，所以被控端会在虚拟 IP 上另起一个数据服务。
//! 这个服务不能复用控制面令牌：
//!
//! * 控制面令牌权限太大（能建会话、能改设备），不该出现在一个只听虚拟网的服务上；
//! * 数据通道只需要「这次会话的两台设备」这一个权限。
//!
//! 格式：`dt1.<payload-b64url>.<hmac-b64url>`，签名用**会话级密钥**（不是 ticket_secret）。

use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::{DeviceId, SessionId};
use serde::{Deserialize, Serialize};

/// 令牌前缀：与控制面票据（`st1`）区分，避免混用。
const TOKEN_PREFIX: &str = "dt1";

fn b64url_encode(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(data)
}

fn b64url_decode(text: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(text)
        .ok()
}

fn hmac_sha256(key: &[u8], message: &[u8]) -> Vec<u8> {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(message);
    mac.finalize().into_bytes().to_vec()
}

/// 数据通道令牌载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataToken {
    pub session_id: SessionId,
    pub host_device_id: DeviceId,
    pub controller_device_id: DeviceId,
    /// 会话建立时双方谈定的权限位（P8：视频/音频/输入/剪贴板/文件）。
    ///
    /// 为什么放进令牌而不是每次去控制面查：数据服务是**独立进程**，
    /// 不连数据库；把权限放进**被签名的**令牌里，既能离线判定，又改不了。
    pub permissions: crate::capability::SessionPermissions,
    pub issued_at: i64,
    pub expires_at: i64,
}

impl DataToken {
    fn signing_message(&self) -> String {
        // 权限位必须进签名：不进的话，改了 payload 里的 permissions 也验得过，
        // 「按会话授权」就成了摆设。
        let p = &self.permissions;
        format!(
            "data|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
            self.session_id,
            self.host_device_id,
            self.controller_device_id,
            u8::from(p.video),
            u8::from(p.audio),
            u8::from(p.input),
            u8::from(p.clipboard),
            u8::from(p.files),
            u8::from(p.files_write),
            self.issued_at,
        ) + &format!("|{}", self.expires_at)
    }

    /// 令牌是否仍然有效。
    pub fn is_valid_at(&self, now: i64) -> bool {
        now < self.expires_at && self.issued_at <= now
    }

    /// 该设备是不是这次会话的参与方。
    pub fn allows(&self, device: DeviceId) -> bool {
        device == self.host_device_id || device == self.controller_device_id
    }
}

/// 签发令牌。
pub fn sign(secret: &[u8], token: &DataToken) -> Result<String> {
    let payload = serde_json::to_vec(token).map_err(|err| {
        EasyRemoteError::new(ErrorCode::InternalError, "cannot encode the data token")
            .with_detail(err.to_string())
    })?;
    let signature = hmac_sha256(secret, token.signing_message().as_bytes());
    Ok(format!(
        "{TOKEN_PREFIX}.{}.{}",
        b64url_encode(&payload),
        b64url_encode(&signature)
    ))
}

/// 校验令牌：前缀 → 签名 → 有效期。
pub fn verify(secret: &[u8], raw: &str, now: i64) -> Result<DataToken> {
    let invalid = || EasyRemoteError::new(ErrorCode::SessionTicketInvalid, "data token is invalid");
    let mut parts = raw.split('.');
    let (prefix, payload_b64, signature_b64) =
        match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(prefix), Some(payload), Some(signature), None) => (prefix, payload, signature),
            _ => return Err(invalid()),
        };
    if prefix != TOKEN_PREFIX {
        return Err(invalid());
    }
    let payload = b64url_decode(payload_b64).ok_or_else(invalid)?;
    let signature = b64url_decode(signature_b64).ok_or_else(invalid)?;
    let token: DataToken = serde_json::from_slice(&payload).map_err(|_| invalid())?;
    let expected = hmac_sha256(secret, token.signing_message().as_bytes());
    if !er_core::util::constant_time_eq(&expected, &signature) {
        return Err(invalid());
    }
    if !token.is_valid_at(now) {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionExpired,
            "data token has expired",
        ));
    }
    Ok(token)
}

/// 签发一个绑定会话的令牌，TTL 取「会话剩余时间」与配置上限的较小值。
pub fn issue(
    secret: &[u8],
    session_id: SessionId,
    host_device_id: DeviceId,
    controller_device_id: DeviceId,
    permissions: crate::capability::SessionPermissions,
    session_expires_at: i64,
    max_ttl_ms: i64,
) -> Result<(String, DataToken)> {
    let now = er_core::time::now_ms();
    let expires_at = session_expires_at.min(now + max_ttl_ms.max(1_000));
    let token = DataToken {
        session_id,
        host_device_id,
        controller_device_id,
        permissions,
        issued_at: now,
        expires_at,
    };
    let signed = sign(secret, &token)?;
    Ok((signed, token))
}

/// 数据令牌的解析错误（与业务错误区分，供数据服务用）。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("malformed data token")]
pub struct MalformedToken;

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"data-token-test-secret-0123456789";

    #[test]
    fn a_signed_token_round_trips() {
        let session = SessionId::generate();
        let host = DeviceId::generate();
        let controller = DeviceId::generate();
        let (signed, token) = issue(
            SECRET,
            session,
            host,
            controller,
            Default::default(),
            er_core::time::now_ms() + 60_000,
            30_000,
        )
        .expect("issue");
        assert!(signed.starts_with("dt1."));
        let parsed = verify(SECRET, &signed, er_core::time::now_ms()).expect("verify");
        assert_eq!(parsed, token);
        assert!(parsed.allows(host));
        assert!(parsed.allows(controller));
        assert!(!parsed.allows(DeviceId::generate()));
    }

    #[test]
    fn the_ttl_never_outlives_the_session() {
        let now = er_core::time::now_ms();
        let (_, token) = issue(
            SECRET,
            SessionId::generate(),
            DeviceId::generate(),
            DeviceId::generate(),
            Default::default(),
            now + 5_000,
            600_000,
        )
        .expect("issue");
        assert_eq!(token.expires_at, now + 5_000, "session expiry wins");
    }

    /// 改载荷、留签名 → 必须失败（签名覆盖的是整个载荷）。
    #[test]
    fn a_modified_payload_is_rejected() {
        let (signed, _) = issue(
            SECRET,
            SessionId::generate(),
            DeviceId::generate(),
            DeviceId::generate(),
            Default::default(),
            er_core::time::now_ms() + 60_000,
            30_000,
        )
        .expect("issue");
        let parts: Vec<&str> = signed.split('.').collect();
        assert_eq!(parts.len(), 3);
        let payload = b64url_decode(parts[1]).expect("payload");
        let mut value: serde_json::Value = serde_json::from_slice(&payload).expect("json");
        // 把会话换成另一个：签名还是原来那份。
        value["session_id"] = serde_json::Value::String(SessionId::generate().to_string());
        let tampered_payload = serde_json::to_vec(&value).expect("json");
        let tampered = format!(
            "{}.{}.{}",
            parts[0],
            b64url_encode(&tampered_payload),
            parts[2]
        );
        assert!(
            verify(SECRET, &tampered, er_core::time::now_ms()).is_err(),
            "a modified payload must not verify"
        );
    }

    /// 签发时间在未来的令牌不能用（防「时钟被拨回去」的窗口）。
    #[test]
    fn a_token_issued_in_the_future_is_rejected() {
        let token = DataToken {
            session_id: SessionId::generate(),
            host_device_id: DeviceId::generate(),
            controller_device_id: DeviceId::generate(),
            permissions: Default::default(),
            issued_at: er_core::time::now_ms() + 60_000,
            expires_at: er_core::time::now_ms() + 120_000,
        };
        let signed = sign(SECRET, &token).expect("sign");
        assert!(verify(SECRET, &signed, er_core::time::now_ms()).is_err());
    }

    /// 过期与篡改要能区分：前者让客户端重新申请，后者说明有人在改包。
    #[test]
    fn expiry_and_tampering_report_different_errors() {
        let (signed, _) = issue(
            SECRET,
            SessionId::generate(),
            DeviceId::generate(),
            DeviceId::generate(),
            Default::default(),
            er_core::time::now_ms() + 60_000,
            30_000,
        )
        .expect("issue");
        let expired =
            verify(SECRET, &signed, er_core::time::now_ms() + 600_000).expect_err("expired");
        assert_eq!(expired.code, ErrorCode::SessionExpired);
        let tampered =
            verify(b"another-secret", &signed, er_core::time::now_ms()).expect_err("tampered");
        assert_eq!(tampered.code, ErrorCode::SessionTicketInvalid);
    }

    #[test]
    fn tampering_and_expiry_are_rejected() {
        let (signed, _) = issue(
            SECRET,
            SessionId::generate(),
            DeviceId::generate(),
            DeviceId::generate(),
            Default::default(),
            er_core::time::now_ms() + 60_000,
            30_000,
        )
        .expect("issue");
        assert!(verify(b"other-secret", &signed, er_core::time::now_ms()).is_err());
        assert!(verify(
            SECRET,
            &signed.replacen("dt1.", "st1.", 1),
            er_core::time::now_ms()
        )
        .is_err());
        assert!(verify(SECRET, &signed, er_core::time::now_ms() + 120_000).is_err());
    }
}
