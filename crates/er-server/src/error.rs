//! HTTP error mapping.
//!
//! Every handler returns crate::error::ApiError, which serialises to
//! er_proto::api::ErrorBody and derives its HTTP status from
//! ErrorCode::http_status so the registry stays the single source of truth.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use er_core::error::{EasyRemoteError, ErrorCode};
use er_proto::api::ErrorBody;

/// Handler-level error wrapper.
#[derive(Debug, Clone)]
pub struct ApiError {
    pub error: EasyRemoteError,
}

impl ApiError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            error: EasyRemoteError::new(code, message),
        }
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.error.detail = Some(detail.into());
        self
    }

    pub fn code(&self) -> ErrorCode {
        self.error.code
    }

    pub fn status(&self) -> StatusCode {
        StatusCode::from_u16(self.error.code.http_status())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
    }

    /// Convert into the wire body, applying the detail whitelist (R5).
    pub fn body(&self) -> ErrorBody {
        let detail = self
            .error
            .detail
            .as_deref()
            .and_then(|raw| {
                let safe = safe_detail(raw);
                if safe.is_none() {
                    // 原文只进日志：响应体里不能出现 SQL、路径或内部结构。
                    tracing::debug!(
                        code = %self.error.code,
                        detail = %raw,
                        "dropped error detail that is not whitelisted"
                    );
                }
                safe
            })
            .map(str::to_string);
        // 可重试的码自带「建议等多久」：`ErrorCode::retry_after()` 早就写好了，
        // 但**以前没有任何调用方**——只有 `ratelimit.rs` 手写 `retry_after=<窗口>`。
        // 于是除限流以外的 13 个可重试码（网络选路、编解码、存储……）都不带等待建议，
        // 客户端只能一律说「请稍后重试」。这里补上；已有 detail 时不覆盖。
        let detail = detail.or_else(|| {
            self.error
                .code
                .retry_after()
                .map(|wait| format!("retry_after={}", wait.as_secs()))
        });
        ErrorBody {
            code: self.error.code,
            er_code: self.error.code.token(),
            message: self.error.message.clone(),
            detail,
            request_id: None,
        }
    }
}

impl From<EasyRemoteError> for ApiError {
    fn from(error: EasyRemoteError) -> Self {
        Self { error }
    }
}

impl From<crate::db::DbError> for ApiError {
    fn from(error: crate::db::DbError) -> Self {
        Self {
            error: error.into_domain(),
        }
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(error: serde_json::Error) -> Self {
        Self {
            error: EasyRemoteError::new(ErrorCode::InternalError, "json serialisation failed")
                .with_detail(error.to_string()),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        // 错误码分布进 /metrics；只记码，不记请求内容（R5）。
        crate::metrics::record_error(&self.error.code.token());
        (self.status(), Json(self.body())).into_response()
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.error)
    }
}

impl std::error::Error for ApiError {}

/// Convenience alias for handlers.
pub type ApiResult<T> = std::result::Result<T, ApiError>;

/// 客户端请求体不合法时使用的错误码（ER-9008 / HTTP 400）。
///
/// 过去借用 `SessionVersionMismatch`(4008)，客户端无法区分「协议版本不符」与
/// 「请求体不合法」；P0-T4 起改用注册表里的独立条目。
pub const BAD_REQUEST: ErrorCode = ErrorCode::RequestInvalid;

/// `detail` 允许回给客户端的字段前缀白名单。
///
/// R5：响应体只允许携带可展示的结构化信息；数据库错误、serde 报错、文件路径
/// 等原文一律只进日志。这里是最后一道闸：新增 detail 必须使用下列前缀之一，
/// 否则在 [`ApiError::body`] 里被丢弃并记录 debug 日志。
const SAFE_DETAIL_PREFIXES: [&str; 5] =
    ["attempts=", "field=", "retry_after=", "mode=", "session="];

/// 过滤 detail：只保留白名单前缀的第一段，且长度受限。
fn safe_detail(detail: &str) -> Option<&str> {
    let head = detail.split(';').next()?.trim();
    if head.is_empty() || head.len() > 64 {
        return None;
    }
    if SAFE_DETAIL_PREFIXES
        .iter()
        .any(|prefix| head.starts_with(prefix))
    {
        Some(head)
    } else {
        None
    }
}

/// Parse a JSON request body, mapping codec failures to a 400 ErrorBody.
pub fn parse_body<T: serde::de::DeserializeOwned>(body: &axum::body::Bytes) -> ApiResult<T> {
    if body.is_empty() {
        return Err(ApiError::new(BAD_REQUEST, "request body is required"));
    }
    serde_json::from_slice(body).map_err(|err| {
        // 解析原文只进日志；响应体只给稳定文案（R5）。
        tracing::debug!(error = %err, "request body failed to parse");
        ApiError::new(BAD_REQUEST, "invalid request body")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use er_proto::api::ErrorBody;

    #[test]
    fn status_follows_registry() {
        assert_eq!(
            ApiError::new(ErrorCode::AuthTokenInvalid, "x").status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            ApiError::new(ErrorCode::AuthForbidden, "x").status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            ApiError::new(ErrorCode::SessionNotFound, "x").status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            ApiError::new(ErrorCode::AuthEmailTaken, "x").status(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            ApiError::new(ErrorCode::AuthRateLimited, "x").status(),
            StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(
            ApiError::new(ErrorCode::NotImplemented, "x").status(),
            StatusCode::NOT_IMPLEMENTED
        );
        assert_eq!(
            ApiError::new(ErrorCode::InternalStorage, "x").status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    /// 响应体必须同时带「机器名」和「ER 编号」：
    /// 客户端按编号做文案映射，不用各自维护一张名字表。
    #[test]
    fn body_carries_the_er_number_as_well_as_the_name() {
        let err = ApiError::new(ErrorCode::DevicePinMissing, "no pin");
        let body = err.body();
        assert_eq!(body.code, ErrorCode::DevicePinMissing);
        assert_eq!(body.er_code, "ER-2012");
    }

    #[test]
    fn body_carries_code_and_detail() {
        let err =
            ApiError::new(ErrorCode::PairingCodeInvalid, "bad code").with_detail("attempts=2");
        let body: ErrorBody = err.body();
        assert_eq!(body.code, ErrorCode::PairingCodeInvalid);
        assert_eq!(body.detail.as_deref(), Some("attempts=2"));
        assert!(serde_json::to_string(&body)
            .unwrap()
            .contains("PAIRING_CODE_INVALID"));
    }

    #[test]
    fn parse_body_rejects_empty_and_malformed() {
        assert_eq!(
            parse_body::<serde_json::Value>(&axum::body::Bytes::new())
                .unwrap_err()
                .code(),
            BAD_REQUEST
        );
        let err =
            parse_body::<serde_json::Value>(&axum::body::Bytes::from_static(b"{oops")).unwrap_err();
        assert_eq!(err.status(), StatusCode::BAD_REQUEST);
        assert_eq!(err.body().code, ErrorCode::RequestInvalid);
        // R5：serde 原文不得出现在响应体里。
        assert!(err.body().detail.is_none());
    }

    #[test]
    fn detail_whitelist_keeps_structured_values_only() {
        let safe = ApiError::new(ErrorCode::PairingCodeInvalid, "bad code")
            .with_detail("attempts=3; left=2");
        assert_eq!(safe.body().detail.as_deref(), Some("attempts=3"));

        let leaked = ApiError::new(ErrorCode::InternalStorage, "storage failed")
            .with_detail("SELECT * FROM devices WHERE id = 'dev_01'");
        assert!(leaked.body().detail.is_none());

        let too_long = ApiError::new(ErrorCode::InternalStorage, "storage failed")
            .with_detail(format!("field={}", "x".repeat(80)));
        assert!(too_long.body().detail.is_none());
    }
}

/// 可重试的码即使调用方没写 detail，也要带上「建议等多久」。
///
/// 以前 `ErrorCode::retry_after()` 没有任何调用方——14 个可重试码里只有限流那条
/// （`ratelimit.rs` 手写）会带 `retry_after`，其余 13 个客户端只能干等。
#[test]
fn retryable_codes_carry_a_retry_after_hint() {
    let err = ApiError::new(ErrorCode::NetStunTimeout, "stun timed out");
    let body = err.body();
    assert_eq!(body.detail.as_deref(), Some("retry_after=3"), "{body:?}");

    // 不可重试的码不该凭空多出等待建议。
    let err = ApiError::new(ErrorCode::DeviceNotFound, "missing");
    assert_eq!(err.body().detail, None);

    // 调用方自己给的 detail 优先，不被覆盖。
    let err = ApiError::new(ErrorCode::AuthRateLimited, "slow down")
        .with_detail("retry_after=60".to_string());
    assert_eq!(err.body().detail.as_deref(), Some("retry_after=60"));
}
