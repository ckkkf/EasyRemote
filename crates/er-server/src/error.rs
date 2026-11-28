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

    /// Convert into the wire body.
    pub fn body(&self) -> ErrorBody {
        ErrorBody {
            code: self.error.code,
            message: self.error.message.clone(),
            detail: self.error.detail.clone(),
            request_id: None,
        }
    }
}

impl From<EasyRemoteError> for ApiError {
    fn from(error: EasyRemoteError) -> Self {
        Self { error }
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

/// Code used for malformed or semantically invalid client payloads.
///
/// The shared registry has no dedicated "bad request" entry; the wire-contract
/// mismatch code is the closest stable 400 mapping and keeps HTTP semantics
/// correct while ConfigInvalid stays reserved for server configuration.
pub const BAD_REQUEST: ErrorCode = ErrorCode::SessionVersionMismatch;

/// Parse a JSON request body, mapping codec failures to a 400 ErrorBody.
pub fn parse_body<T: serde::de::DeserializeOwned>(body: &axum::body::Bytes) -> ApiResult<T> {
    if body.is_empty() {
        return Err(ApiError::new(BAD_REQUEST, "request body is required"));
    }
    serde_json::from_slice(body).map_err(|err| {
        ApiError::new(BAD_REQUEST, "invalid request body").with_detail(err.to_string())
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
        assert!(err.body().detail.is_some());
    }
}
