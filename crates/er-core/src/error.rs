//! Unified error-code registry.
//!
//! Every failure that crosses a module boundary (and every failure that is
//! reported to the user or to the control plane) carries a stable ER-code.
//! Codes are part of the public contract: clients, server, and documentation
//! reference the same registry, so the numeric block layout below must stay
//! stable forever.
//!
//! Block layout:
//! * ER-1xxx  authentication / authorisation
//! * ER-2xxx  device management and pairing
//! * ER-3xxx  networking, NAT traversal, relay
//! * ER-4xxx  session lifecycle and media negotiation
//! * ER-5xxx  media pipeline (capture, encode, decode, render)
//! * ER-6xxx  file transfer
//! * ER-7xxx  clipboard synchronisation
//! * ER-8xxx  input injection and control channel
//! * ER-9xxx  server, storage, configuration and internal faults

use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::Duration;

/// Stable machine-readable error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    // 1xxx auth
    AuthInvalidCredentials,
    AuthTokenExpired,
    AuthTokenInvalid,
    AuthRefreshReuse,
    AuthRateLimited,
    AuthPasswordPolicy,
    AuthEmailTaken,
    /// 用户名已被占用（与邮箱占用区分，便于客户端给出正确提示）。
    AuthUsernameTaken,
    /// 图形验证码错误或已过期。
    AuthCaptchaInvalid,
    /// 请求签名缺失、过期或校验失败（含 nonce 重放）。
    AuthSignatureInvalid,
    /// 客户端版本低于服务端要求的最低版本。
    ClientVersionTooOld,
    AuthForbidden,

    // 2xxx device
    DeviceNotFound,
    DeviceOffline,
    DeviceRevoked,
    DeviceKeyMismatch,
    DeviceAlreadyBound,
    /// 账号下设备数已达上限（虚拟网地址耗尽）。
    DeviceQuotaExceeded,
    /// 该设备当前没有可用的连接 PIN（没开 PIN 策略，或已被取用/过期）。
    DevicePinMissing,
    PairingCodeInvalid,
    PairingExpired,
    PairingDenied,
    PairingTooManyAttempts,
    /// 服务端关闭了无人值守模式（运营一键全关）。
    UnattendedDisabled,

    // 3xxx network
    NetNoCandidatePair,
    NetStunTimeout,
    /// 打洞失败。**由网格运行时（EasyTier）判定**，控制面目前不直接返回；
    /// 保留它是因为客户端要能按「换个路径重试」处理，且重试间隔已按此码配置。
    NetHolePunchFailed,
    NetRelayUnavailable,
    NetRelayRejected,
    /// 两端地址族不匹配（IPv4 vs IPv6）。同样由网格层判定，控制面不直接返回。
    NetUnsupportedAddressFamily,
    NetSessionMismatch,
    NetPacketAuthFailed,
    NetMtuExceeded,
    NetPathDegraded,

    // 4xxx session
    SessionNotFound,
    SessionExpired,
    SessionAlreadyActive,
    SessionRejectedByHost,
    SessionTicketInvalid,
    SessionPermissionDenied,
    SessionHandshakeFailed,
    SessionVersionMismatch,

    // 5xxx media
    MediaCapturePermission,
    MediaCaptureUnavailable,
    MediaDisplayNotFound,
    MediaEncoderUnavailable,
    MediaEncoderFailed,
    MediaDecoderUnavailable,
    MediaDecoderFailed,
    MediaUnsupportedFormat,
    MediaProfileUnsupported,

    // 6xxx files
    FileAccessDenied,
    FileNotFound,
    FileAlreadyExists,
    FilePathInvalid,
    FileTooLarge,
    FileSpaceInsufficient,
    FileHashMismatch,
    FileTransferAborted,
    FileTransferTimeout,
    FileChunkOutOfOrder,

    // 7xxx clipboard
    ClipboardSyncDisabled,
    ClipboardPermissionDenied,
    ClipboardPayloadTooLarge,
    ClipboardUnsupportedFormat,

    // 8xxx input
    InputPermissionDenied,
    InputInjectionFailed,
    InputUnsupportedEvent,
    InputRateLimited,

    // 9xxx internal
    InternalError,
    InternalStorage,
    ConfigInvalid,
    ConfigMissing,
    NotImplemented,
    Cancelled,
    /// Malformed or semantically invalid client payload (HTTP 400).
    /// Added so 400 responses stop borrowing the wire-contract mismatch code.
    RequestInvalid,
    /// 请求的路径没有对应的端点（不是资源不存在，是这个 API 不存在）。
    RouteNotFound,
}

impl ErrorCode {
    /// Numeric wire code, e.g. 1001.
    pub const fn number(self) -> u16 {
        use ErrorCode::*;
        match self {
            AuthInvalidCredentials => 1001,
            AuthTokenExpired => 1002,
            AuthTokenInvalid => 1003,
            AuthRefreshReuse => 1004,
            AuthRateLimited => 1005,
            AuthPasswordPolicy => 1006,
            AuthEmailTaken => 1007,
            AuthForbidden => 1008,
            AuthUsernameTaken => 1009,
            AuthCaptchaInvalid => 1010,
            AuthSignatureInvalid => 1011,
            ClientVersionTooOld => 1012,

            DeviceNotFound => 2001,
            DeviceOffline => 2002,
            DeviceRevoked => 2003,
            DeviceKeyMismatch => 2004,
            DeviceAlreadyBound => 2005,
            DeviceQuotaExceeded => 2011,
            DevicePinMissing => 2012,
            PairingCodeInvalid => 2006,
            PairingExpired => 2007,
            PairingDenied => 2008,
            PairingTooManyAttempts => 2009,
            UnattendedDisabled => 2010,

            NetNoCandidatePair => 3001,
            NetStunTimeout => 3002,
            NetHolePunchFailed => 3003,
            NetRelayUnavailable => 3004,
            NetRelayRejected => 3005,
            NetUnsupportedAddressFamily => 3006,
            NetSessionMismatch => 3007,
            NetPacketAuthFailed => 3008,
            NetMtuExceeded => 3009,
            NetPathDegraded => 3010,

            SessionNotFound => 4001,
            SessionExpired => 4002,
            SessionAlreadyActive => 4003,
            SessionRejectedByHost => 4004,
            SessionTicketInvalid => 4005,
            SessionPermissionDenied => 4006,
            SessionHandshakeFailed => 4007,
            SessionVersionMismatch => 4008,

            MediaCapturePermission => 5001,
            MediaCaptureUnavailable => 5002,
            MediaDisplayNotFound => 5003,
            MediaEncoderUnavailable => 5004,
            MediaEncoderFailed => 5005,
            MediaDecoderUnavailable => 5006,
            MediaDecoderFailed => 5007,
            MediaUnsupportedFormat => 5008,
            MediaProfileUnsupported => 5009,

            FileAccessDenied => 6001,
            FileNotFound => 6002,
            FileAlreadyExists => 6003,
            FilePathInvalid => 6004,
            FileTooLarge => 6005,
            FileSpaceInsufficient => 6006,
            FileHashMismatch => 6007,
            FileTransferAborted => 6008,
            FileTransferTimeout => 6009,
            FileChunkOutOfOrder => 6010,

            ClipboardSyncDisabled => 7001,
            ClipboardPermissionDenied => 7002,
            ClipboardPayloadTooLarge => 7003,
            ClipboardUnsupportedFormat => 7004,

            InputPermissionDenied => 8001,
            InputInjectionFailed => 8002,
            InputUnsupportedEvent => 8003,
            InputRateLimited => 8004,

            InternalError => 9001,
            InternalStorage => 9002,
            ConfigInvalid => 9003,
            ConfigMissing => 9004,
            NotImplemented => 9006,
            Cancelled => 9007,
            RequestInvalid => 9008,
            RouteNotFound => 9009,
        }
    }

    /// Canonical token used in the wire format and in logs.
    pub fn token(self) -> String {
        format!("ER-{}", self.number())
    }

    /// Whether the caller may reasonably retry the same operation.
    pub const fn retryable(self) -> bool {
        use ErrorCode::*;
        matches!(
            self,
            AuthRateLimited
                | NetNoCandidatePair
                | NetStunTimeout
                | NetHolePunchFailed
                | NetRelayUnavailable
                | NetPathDegraded
                | SessionAlreadyActive
                | MediaEncoderFailed
                | MediaDecoderFailed
                | FileTransferTimeout
                | FileChunkOutOfOrder
                | InputRateLimited
                | InternalError
                | Cancelled
        )
    }

    /// Suggested client-side backoff for retryable codes.
    pub const fn retry_after(self) -> Option<Duration> {
        use ErrorCode::*;
        match self {
            AuthRateLimited | InputRateLimited => Some(Duration::from_secs(30)),
            NetStunTimeout | NetHolePunchFailed => Some(Duration::from_secs(3)),
            NetRelayUnavailable => Some(Duration::from_secs(5)),
            _ if self.retryable() => Some(Duration::from_secs(1)),
            _ => None,
        }
    }

    /// HTTP status mapping for the control plane.
    pub const fn http_status(self) -> u16 {
        use ErrorCode::*;
        match self {
            AuthInvalidCredentials
            | AuthTokenExpired
            | AuthTokenInvalid
            | AuthRefreshReuse
            | AuthSignatureInvalid => 401,
            AuthForbidden
            | SessionPermissionDenied
            | FileAccessDenied
            | ClipboardPermissionDenied
            | DeviceRevoked
            | UnattendedDisabled => 403,
            DeviceNotFound | SessionNotFound | FileNotFound | DevicePinMissing => 404,
            DeviceOffline | SessionAlreadyActive => 409,
            AuthEmailTaken | AuthUsernameTaken | DeviceAlreadyBound | FileAlreadyExists => 409,
            AuthRateLimited | PairingTooManyAttempts | InputRateLimited => 429,
            DeviceQuotaExceeded => 409,
            FileTooLarge | ClipboardPayloadTooLarge => 413,
            ClientVersionTooOld => 426,
            NotImplemented => 501,
            RequestInvalid => 400,
            RouteNotFound => 404,
            _ if self.number() >= 9000 => 500,
            _ => 400,
        }
    }

    /// Stable lowercase slug used by clients for i18n keys.
    pub const fn slug(self) -> &'static str {
        use ErrorCode::*;
        match self {
            AuthInvalidCredentials => "auth.invalid_credentials",
            AuthTokenExpired => "auth.token_expired",
            AuthTokenInvalid => "auth.token_invalid",
            AuthRefreshReuse => "auth.refresh_reuse",
            AuthRateLimited => "auth.rate_limited",
            AuthPasswordPolicy => "auth.password_policy",
            AuthEmailTaken => "auth.email_taken",
            AuthForbidden => "auth.forbidden",
            AuthUsernameTaken => "auth.username_taken",
            AuthCaptchaInvalid => "auth.captcha_invalid",
            AuthSignatureInvalid => "auth.signature_invalid",
            ClientVersionTooOld => "client.version_too_old",
            DeviceNotFound => "device.not_found",
            DevicePinMissing => "device.pin_missing",
            DeviceOffline => "device.offline",
            DeviceRevoked => "device.revoked",
            DeviceKeyMismatch => "device.key_mismatch",
            DeviceAlreadyBound => "device.already_bound",
            PairingCodeInvalid => "pairing.code_invalid",
            PairingExpired => "pairing.expired",
            PairingDenied => "pairing.denied",
            PairingTooManyAttempts => "pairing.too_many_attempts",
            DeviceQuotaExceeded => "device.quota_exceeded",
            UnattendedDisabled => "device.unattended_disabled",
            NetNoCandidatePair => "net.no_candidate_pair",
            NetStunTimeout => "net.stun_timeout",
            NetHolePunchFailed => "net.hole_punch_failed",
            NetRelayUnavailable => "net.relay_unavailable",
            NetRelayRejected => "net.relay_rejected",
            NetUnsupportedAddressFamily => "net.unsupported_address_family",
            NetSessionMismatch => "net.session_mismatch",
            NetPacketAuthFailed => "net.packet_auth_failed",
            NetMtuExceeded => "net.mtu_exceeded",
            NetPathDegraded => "net.path_degraded",
            SessionNotFound => "session.not_found",
            SessionExpired => "session.expired",
            SessionAlreadyActive => "session.already_active",
            SessionRejectedByHost => "session.rejected_by_host",
            SessionTicketInvalid => "session.ticket_invalid",
            SessionPermissionDenied => "session.permission_denied",
            SessionHandshakeFailed => "session.handshake_failed",
            SessionVersionMismatch => "session.version_mismatch",
            MediaCapturePermission => "media.capture_permission",
            MediaCaptureUnavailable => "media.capture_unavailable",
            MediaDisplayNotFound => "media.display_not_found",
            MediaEncoderUnavailable => "media.encoder_unavailable",
            MediaEncoderFailed => "media.encoder_failed",
            MediaDecoderUnavailable => "media.decoder_unavailable",
            MediaDecoderFailed => "media.decoder_failed",
            MediaUnsupportedFormat => "media.unsupported_format",
            MediaProfileUnsupported => "media.profile_unsupported",
            FileAccessDenied => "file.access_denied",
            FileNotFound => "file.not_found",
            FileAlreadyExists => "file.already_exists",
            FilePathInvalid => "file.path_invalid",
            FileTooLarge => "file.too_large",
            FileSpaceInsufficient => "file.space_insufficient",
            FileHashMismatch => "file.hash_mismatch",
            FileTransferAborted => "file.transfer_aborted",
            FileTransferTimeout => "file.transfer_timeout",
            FileChunkOutOfOrder => "file.chunk_out_of_order",
            ClipboardSyncDisabled => "clipboard.sync_disabled",
            ClipboardPermissionDenied => "clipboard.permission_denied",
            ClipboardPayloadTooLarge => "clipboard.payload_too_large",
            ClipboardUnsupportedFormat => "clipboard.unsupported_format",
            InputPermissionDenied => "input.permission_denied",
            InputInjectionFailed => "input.injection_failed",
            InputUnsupportedEvent => "input.unsupported_event",
            InputRateLimited => "input.rate_limited",
            InternalError => "internal.error",
            InternalStorage => "internal.storage",
            ConfigInvalid => "config.invalid",
            ConfigMissing => "config.missing",
            NotImplemented => "internal.not_implemented",
            Cancelled => "internal.cancelled",
            RequestInvalid => "request.invalid",
            RouteNotFound => "route.not_found",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.token())
    }
}

/// Error payload that can cross process and network boundaries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EasyRemoteError {
    pub code: ErrorCode,
    /// Short human readable message, safe to display. Never contains secrets.
    pub message: String,
    /// Optional structured detail (for diagnostics, not for display).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl EasyRemoteError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            detail: None,
        }
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn code(&self) -> ErrorCode {
        self.code
    }

    pub fn retryable(&self) -> bool {
        self.code.retryable()
    }
}

impl fmt::Display for EasyRemoteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} ({}): {}",
            self.code.token(),
            self.code.slug(),
            self.message
        )
    }
}

impl std::error::Error for EasyRemoteError {}

macro_rules! define_ctor {
    ($fn_name:ident, $variant:ident) => {
        pub fn $fn_name(message: impl Into<String>) -> EasyRemoteError {
            EasyRemoteError::new(ErrorCode::$variant, message)
        }
    };
}

// Frequently used constructors; keeps call sites short and consistent.
impl EasyRemoteError {
    define_ctor!(invalid_credentials, AuthInvalidCredentials);
    define_ctor!(token_expired, AuthTokenExpired);
    define_ctor!(forbidden, AuthForbidden);
    define_ctor!(device_offline, DeviceOffline);
    define_ctor!(session_not_found, SessionNotFound);
    define_ctor!(session_expired, SessionExpired);
    define_ctor!(permission_denied, SessionPermissionDenied);
    define_ctor!(internal, InternalError);
    define_ctor!(cancelled, Cancelled);
    define_ctor!(not_implemented, NotImplemented);
}

impl From<serde_json::Error> for EasyRemoteError {
    fn from(value: serde_json::Error) -> Self {
        EasyRemoteError::new(ErrorCode::InternalError, "json codec failure")
            .with_detail(value.to_string())
    }
}

pub type Result<T, E = EasyRemoteError> = std::result::Result<T, E>;

#[cfg(test)]
mod tests {
    #[test]
    fn device_quota_exceeded_maps_to_409() {
        // 账号设备数到上限是「资源冲突」，不是服务故障：必须是 4xx，
        // 否则监控会把它当 5xx 报警，运营也查不出是配额问题。
        use super::ErrorCode;
        assert_eq!(ErrorCode::DeviceQuotaExceeded.http_status(), 409);
        assert_eq!(ErrorCode::DeviceQuotaExceeded.number(), 2011);
        assert_eq!(
            ErrorCode::DeviceQuotaExceeded.slug(),
            "device.quota_exceeded"
        );
    }
    use super::*;

    #[test]
    fn numbers_are_unique_and_in_range() {
        // Enumerating every variant is intentional: adding a variant forces the
        // author to think about the numeric registry.
        let all = [
            ErrorCode::AuthInvalidCredentials,
            ErrorCode::AuthTokenExpired,
            ErrorCode::AuthTokenInvalid,
            ErrorCode::AuthRefreshReuse,
            ErrorCode::AuthRateLimited,
            ErrorCode::AuthPasswordPolicy,
            ErrorCode::AuthEmailTaken,
            ErrorCode::AuthUsernameTaken,
            ErrorCode::AuthCaptchaInvalid,
            ErrorCode::AuthSignatureInvalid,
            ErrorCode::AuthForbidden,
            ErrorCode::DeviceNotFound,
            ErrorCode::DeviceOffline,
            ErrorCode::DeviceRevoked,
            ErrorCode::DeviceKeyMismatch,
            ErrorCode::DeviceAlreadyBound,
            ErrorCode::PairingCodeInvalid,
            ErrorCode::PairingExpired,
            ErrorCode::PairingDenied,
            ErrorCode::PairingTooManyAttempts,
            ErrorCode::NetNoCandidatePair,
            ErrorCode::NetStunTimeout,
            ErrorCode::NetHolePunchFailed,
            ErrorCode::NetRelayUnavailable,
            ErrorCode::NetRelayRejected,
            ErrorCode::NetUnsupportedAddressFamily,
            ErrorCode::NetSessionMismatch,
            ErrorCode::NetPacketAuthFailed,
            ErrorCode::NetMtuExceeded,
            ErrorCode::NetPathDegraded,
            ErrorCode::SessionNotFound,
            ErrorCode::SessionExpired,
            ErrorCode::SessionAlreadyActive,
            ErrorCode::SessionRejectedByHost,
            ErrorCode::SessionTicketInvalid,
            ErrorCode::SessionPermissionDenied,
            ErrorCode::SessionHandshakeFailed,
            ErrorCode::SessionVersionMismatch,
            ErrorCode::MediaCapturePermission,
            ErrorCode::MediaCaptureUnavailable,
            ErrorCode::MediaDisplayNotFound,
            ErrorCode::MediaEncoderUnavailable,
            ErrorCode::MediaEncoderFailed,
            ErrorCode::MediaDecoderUnavailable,
            ErrorCode::MediaDecoderFailed,
            ErrorCode::MediaUnsupportedFormat,
            ErrorCode::MediaProfileUnsupported,
            ErrorCode::FileAccessDenied,
            ErrorCode::FileNotFound,
            ErrorCode::FileAlreadyExists,
            ErrorCode::FilePathInvalid,
            ErrorCode::FileTooLarge,
            ErrorCode::FileSpaceInsufficient,
            ErrorCode::FileHashMismatch,
            ErrorCode::FileTransferAborted,
            ErrorCode::FileTransferTimeout,
            ErrorCode::FileChunkOutOfOrder,
            ErrorCode::ClipboardSyncDisabled,
            ErrorCode::ClipboardPermissionDenied,
            ErrorCode::ClipboardPayloadTooLarge,
            ErrorCode::ClipboardUnsupportedFormat,
            ErrorCode::InputPermissionDenied,
            ErrorCode::InputInjectionFailed,
            ErrorCode::InputUnsupportedEvent,
            ErrorCode::InputRateLimited,
            ErrorCode::InternalError,
            ErrorCode::InternalStorage,
            ErrorCode::ConfigInvalid,
            ErrorCode::ConfigMissing,
            ErrorCode::NotImplemented,
            ErrorCode::Cancelled,
            ErrorCode::RequestInvalid,
            ErrorCode::RouteNotFound,
        ];
        let mut seen = std::collections::HashSet::new();
        for code in all {
            assert!(seen.insert(code.number()), "duplicate number for {code:?}");
            assert!(!code.slug().is_empty());
            assert!((1000..10_000).contains(&code.number()));
        }
    }

    #[test]
    fn wire_roundtrip() {
        let err = EasyRemoteError::new(ErrorCode::NetHolePunchFailed, "no path")
            .with_detail("both peers behind symmetric nat");
        let json = serde_json::to_string(&err).unwrap();
        assert!(json.contains("NET_HOLE_PUNCH_FAILED"));
        let back: EasyRemoteError = serde_json::from_str(&json).unwrap();
        assert_eq!(err, back);
        assert!(back.retryable());
    }

    /// 「没有可用 PIN」必须是**独立的码**：客户端据此决定是走免密还是提示重输。
    /// 以前它复用了 `PairingCodeInvalid`，把两种语义混在一起。
    #[test]
    fn device_pin_missing_is_a_distinct_code() {
        assert_eq!(ErrorCode::DevicePinMissing.number(), 2012);
        assert_eq!(ErrorCode::DevicePinMissing.token(), "ER-2012");
        assert_eq!(ErrorCode::DevicePinMissing.http_status(), 404);
        assert_eq!(ErrorCode::DevicePinMissing.slug(), "device.pin_missing");
        assert_ne!(ErrorCode::DevicePinMissing, ErrorCode::PairingCodeInvalid);
    }

    #[test]
    fn http_status_mapping() {
        assert_eq!(ErrorCode::AuthInvalidCredentials.http_status(), 401);
        assert_eq!(ErrorCode::SessionPermissionDenied.http_status(), 403);
        assert_eq!(ErrorCode::DeviceNotFound.http_status(), 404);
        assert_eq!(ErrorCode::AuthRateLimited.http_status(), 429);
        assert_eq!(ErrorCode::InternalStorage.http_status(), 500);
    }
}
