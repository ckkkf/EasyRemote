//! Control-plane REST contract (HTTP/JSON).
//!
//! Conventions:
//! * paths are versioned under /api/v1,
//! * every error response body is an ErrorBody with a stable ER-code,
//! * timestamps are Unix milliseconds (UTC),
//! * secrets never appear in responses except the one-time device token and the
//!   session ticket, both of which are short lived.

use crate::capability::{Capabilities, SessionPermissions};
use er_core::error::ErrorCode;
use er_core::ids::{DeviceId, PairingId, SessionId, UserId};
use serde::{Deserialize, Serialize};

/// Unix timestamp in milliseconds.
pub type TimestampMs = i64;

/// 游标分页容器（R8.2）。
///
/// `items` 是本页数据；`next_cursor` 为空表示到底了。服务端不返回总数
/// （大表 COUNT(*) 太贵），客户端靠 `has_more` 决定要不要继续翻。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub has_more: bool,
}

impl<T> Page<T> {
    /// 用已取到的行构造一页；多取的那一行用来判断 `has_more`，不进结果。
    pub fn from_rows(mut items: Vec<T>, limit: usize, cursor_of: impl Fn(&T) -> String) -> Self {
        let has_more = items.len() > limit;
        if has_more {
            items.truncate(limit);
        }
        let next_cursor = if has_more {
            items.last().map(cursor_of)
        } else {
            None
        };
        Self {
            items,
            next_cursor,
            has_more,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UserDto {
    pub id: UserId,
    pub email: String,
    pub display_name: String,
    pub created_at: TimestampMs,
}

/// 审计流水条目（本人维度；不含 detail/remote_addr，避免泄露内部信息）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEntryDto {
    pub id: String,
    pub at: TimestampMs,
    pub action: String,
    pub target: Option<String>,
    pub actor_device_id: Option<String>,
}

/// 服务端开关快照（客户端据此决定 UI）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BootstrapFeatures {
    pub unattended_allowed: bool,
    pub captcha_required: bool,
    pub require_approval: bool,
    pub require_signature: bool,
}

/// EasyTier 入网配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkBootstrapDto {
    pub network_name: String,
    pub peers: Vec<String>,
    /// 本机（调用者设备）的虚拟 IP；用户令牌调用时为空。
    pub virtual_ip: Option<String>,
    /// 网络密钥（明文，只在 bootstrap 里下发；客户端自己保管）。
    pub secret: String,
    /// 账号网段，例如 `10.144.37.0/24`。
    pub cidr: String,
    pub mtu: u16,
    /// 密钥版本；轮换后 +1，客户端据此判断要不要重新入网。
    pub version: i32,
}

/// 网络密钥轮换结果（P5-T2）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkRotateDto {
    pub version: i32,
    pub rotated_at: TimestampMs,
}

/// 串流参数模板。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamingTemplateDto {
    pub port: u16,
    pub fps: u32,
    pub height: u32,
    pub codec: String,
}

/// 权益位。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntitlementsDto {
    pub plan: String,
    pub max_height: u32,
    pub max_fps: u32,
    pub max_kbps: u32,
}

/// 客户端启动聚合下发（P4-T6）：一次请求拿到建连所需的全部参数。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientBootstrapDto {
    pub api_version: String,
    pub min_client_version: String,
    pub tls_pins: Vec<String>,
    pub update_url: Option<String>,
    pub features: BootstrapFeatures,
    pub network: NetworkBootstrapDto,
    pub streaming: StreamingTemplateDto,
    pub entitlements: EntitlementsDto,
}

/// 会话级数据通道密钥（只发给被控端，P9-T1）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DataSecretDto {
    /// 十六进制 32 字节；数据服务用它验签 `dt1` 令牌。
    pub secret: String,
    pub port: u16,
    pub expires_at: TimestampMs,
}

/// 更新清单（P10-T6）：客户端验签后才允许安装。
///
/// `signature` 是对 `canonical` 串的 Ed25519 签名（base64），canonical 由
/// `UpdateManifest::canonical` 定义——客户端必须用同一份实现拼串，否则永远验不过。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateManifestDto {
    pub platform: String,
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub signature: String,
    pub notes_url: Option<String>,
    /// 这台设备是否在灰度范围内（服务端按设备 id 哈希判定）。
    pub available: bool,
    /// 当前版本低于下限时强制更新。
    pub mandatory: bool,
}

/// 数据通道参数（P9-T1/T2/T6）：客户端据此连被控端的虚拟 IP。",
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DataChannelDto {
    /// 会话级令牌（`dt1.<payload>.<hmac>`），绑会话与两端设备。
    pub token: String,
    /// 被控端监听端口（虚拟网内）。
    pub port: u16,
    pub expires_at: TimestampMs,
    /// 单文件上限（字节）。
    pub max_file_bytes: u64,
    /// 剪贴板单次上限（字节）。
    pub max_clipboard_bytes: u64,
    /// 单会话并发传输上限。
    pub max_concurrent_transfers: u8,
}

/// 一次性建连参数（P4-T5）：只发给主控端，取一次即焚。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectParamsDto {
    /// 被控端虚拟 IP（账号网段内）。
    pub host_virtual_ip: Option<String>,
    /// GameStream 端口。
    pub gamestream_port: u16,
    /// 是否还需要配对 PIN（被控端策略为 password 时）。
    pub requires_pin: bool,
    /// 参数过期时间（毫秒时间戳）。
    pub expires_at: TimestampMs,
}

/// 被控端上报配对 PIN（P4-T7）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DevicePinUpload {
    /// Sunshine 屏幕上显示的 4–12 位数字 PIN。
    pub pin: String,
    /// 绑定到哪次会话；为空表示「下次连接用」。
    #[serde(default)]
    pub session_id: Option<SessionId>,
}

/// 上报成功回执（不回显 PIN 本身）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DevicePinAck {
    pub expires_in: u64,
}

/// 主控端取用配对 PIN（一次性）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DevicePinDto {
    pub pin: String,
    /// 剩余有效期（秒）。
    pub expires_in: u64,
}

/// 客户端上报实际选路（P5-T8）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionPathReport {
    /// `direct` 或 `relay`。
    pub kind: String,
}

/// 校验连接验证码（P4-T2）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionVerifyRequest {
    pub connect_password: String,
}

/// 设置设备连接策略（P3-T5）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DevicePolicyRequest {
    /// `approval` / `password` / `unattended`。
    pub policy: String,
    /// policy=password 时的连接验证码（≥6 位，服务端 Argon2id 存储）。
    #[serde(default)]
    pub connect_password: Option<String>,
    /// policy=unattended 时的二次确认时间戳（毫秒，须在 ±5 分钟内）。
    #[serde(default)]
    pub confirmed_at: Option<TimestampMs>,
}

/// 客户端启动引导（P2-T8/T9）：版本门禁、证书 pin、升级入口。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BootstrapDto {
    pub api_version: String,
    /// 低于这个版本的客户端必须升级（426）。
    pub min_client_version: String,
    /// SPKI 证书 pin（sha256 base64），空表示不强制。
    pub tls_pins: Vec<String>,
    pub update_url: Option<String>,
}

/// 图形验证码下发结果：PNG 以 base64 内联，避免二次请求。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptchaDto {
    /// 一次性 id，注册/登录时随 `captcha_code` 一起回传。
    pub captcha_id: String,
    /// PNG 的 base64（标准字母表，带 padding，浏览器 `atob` 可直接解）。
    pub png_base64: String,
    /// 有效期（秒）。
    pub expires_in: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterRequest {
    pub email: String,
    /// 登录用短名；缺省时由邮箱本地部分派生（服务端保证唯一）。
    #[serde(default)]
    pub username: Option<String>,
    /// 图形验证码 id 与答案（服务端要求时必须提供）。
    #[serde(default)]
    pub captcha_id: Option<String>,
    #[serde(default)]
    pub captcha_code: Option<String>,
    pub password: String,
    pub display_name: String,
}

/// 改密请求（G34）：必须先验旧口令，避免令牌被盗后直接改密锁死原主。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangePasswordRequest {
    /// 当前口令。服务端会用它做一次 Argon2id 校验。
    pub current_password: String,
    /// 新口令。走与注册相同的策略校验。
    pub new_password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginRequest {
    /// 邮箱或用户名。旧客户端仍发 `email` 字段，用别名兼容。
    #[serde(alias = "email")]
    pub identifier: String,
    pub password: String,
    /// 图形验证码 id 与答案（服务端要求时必须提供）。
    #[serde(default)]
    pub captcha_id: Option<String>,
    #[serde(default)]
    pub captcha_code: Option<String>,
    /// Human readable name of the device performing the login; recorded in the
    /// login audit trail.
    #[serde(default)]
    pub device_hint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefreshRequest {
    pub refresh_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenPair {
    pub access_token: String,
    pub refresh_token: String,
    /// Access token lifetime in seconds.
    pub expires_in: u64,
    pub refresh_expires_in: u64,
    pub user: UserDto,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceRegisterRequest {
    pub name: String,
    pub capabilities: Capabilities,
    /// Base64 Ed25519 public key (32 bytes).
    pub public_key: String,
    #[serde(default)]
    pub os_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeviceDto {
    pub id: DeviceId,
    pub user_id: UserId,
    pub name: String,
    pub platform: crate::capability::Platform,
    pub app_version: String,
    pub online: bool,
    pub last_seen: TimestampMs,
    pub created_at: TimestampMs,
    /// True once the user approved this device for inbound connections.
    pub trusted: bool,
    /// True once the device was revoked; its tokens no longer authenticate.
    pub revoked: bool,
    /// First 16 hex chars of SHA-256 of the device public key, shown to the user
    /// so a paired device can be recognised out of band.
    pub fingerprint: String,
    pub capabilities: Capabilities,
    /// 9 位设备码（账号内唯一），用于「输入设备码直连」（P3）。
    pub device_code: String,
    /// 账号网段内的固定虚拟 IP；未分配时为空。
    pub virtual_ip: Option<String>,
    /// 连接策略：approval / password / unattended。
    pub policy: String,
    /// policy=unattended 且已二次确认时才为 true。
    pub unattended: bool,
    /// 是否允许作为被控端。
    pub can_host: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceRegisterResponse {
    pub device: DeviceDto,
    /// One-time device token; the agent stores it in the OS secret store.
    pub device_token: String,
    /// 请求签名密钥（P2-T6）：只在下发时出现一次，客户端存 0600 文件。
    pub signing_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceUpdateRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub trusted: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    /// Created, waiting for the host to approve.
    Pending,
    Approved,
    /// Both peers connected and the handshake completed.
    Active,
    Ended,
    Rejected,
    Expired,
}

impl SessionState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            SessionState::Ended | SessionState::Rejected | SessionState::Expired
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionMode {
    /// Interactive screen control.
    Control,
    /// Read-only screen sharing.
    View,
    /// File transfer only.
    Files,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionCreateRequest {
    pub target_device_id: DeviceId,
    #[serde(default)]
    pub permissions: Option<SessionPermissions>,
    pub mode: SessionMode,
    /// Free-form client note shown in the host's approval dialog.
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionDto {
    pub id: SessionId,
    pub host_device_id: DeviceId,
    pub controller_device_id: DeviceId,
    pub controller_name: String,
    pub state: SessionState,
    pub mode: SessionMode,
    pub permissions: SessionPermissions,
    /// Short-lived, single-use ticket the peer handshake binds to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<String>,
    pub created_at: TimestampMs,
    pub expires_at: TimestampMs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<RelayAllocation>,
    /// 实际路径：direct / relay（P5-T8；未上报时为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_kind: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionApproveRequest {
    /// PIN shown on the host, typed by the controller when the host requires it.
    #[serde(default)]
    pub pin: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionDenyRequest {
    pub reason: String,
}

/// ICE-style candidate descriptor. The protocol is intentionally self-describing
/// so a future transport (QUIC, WebTransport) can add kinds without a version
/// bump.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateDto {
    /// "host" | "srflx" | "relay"
    pub kind: String,
    /// Socket address, e.g. "192.168.1.10:53412" or "[2001:db8::1]:53412".
    pub address: String,
    /// Higher is better; hosts beat server-reflexive beats relay.
    pub priority: u32,
    pub protocol: String,
    /// Related address for reflexive candidates (the base host candidate).
    #[serde(default)]
    pub related: Option<String>,
}

impl CandidateDto {
    pub fn priority_for(kind: &str) -> u32 {
        match kind {
            "host" => 100,
            "srflx" => 80,
            "relay" => 10,
            _ => 1,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CandidateSubmitRequest {
    pub candidates: Vec<CandidateDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CandidateListDto {
    pub session_id: SessionId,
    pub candidates: Vec<CandidateDto>,
    pub generation: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelayAllocation {
    /// UDP address of the relay, e.g. "relay.example.com:3478".
    pub endpoint: String,
    /// Allocation tag carried in every relay datagram.
    pub tag: u32,
    /// Opaque relay credential; the relay verifies it per datagram.
    pub token: String,
    pub expires_at: TimestampMs,
    /// Layer-3 relay bandwidth cap in kbit/s (0 = unlimited).
    pub max_kbps: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeConfigDto {
    pub protocol_version: u16,
    pub min_app_version: String,
    pub session_ticket_ttl_secs: u64,
    pub require_approval: bool,
    pub relay_enabled: bool,
    pub clipboard_max_bytes: usize,
    pub file_chunk_size: u32,
    pub heartbeat_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionDto {
    pub latest_version: String,
    pub min_supported_version: String,
    pub protocol_version: u16,
    pub release_notes_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthDto {
    pub status: String,
    pub version: String,
    pub uptime_secs: u64,
    pub database: String,
}

/// Canonical error body returned by every endpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorBody {
    /// 错误码的**机器名**（`AUTH_SIGNATURE_INVALID`），程序分支用。
    pub code: ErrorCode,
    /// 同一个错误码的 **ER 编号**（`ER-1011`）。客户端按这个做文案映射，
    /// 免得每个客户端各维护一份「名字 → 编号」的表。
    #[serde(default)]
    pub er_code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

impl From<er_core::error::EasyRemoteError> for ErrorBody {
    fn from(err: er_core::error::EasyRemoteError) -> Self {
        Self {
            code: err.code,
            er_code: err.code.token(),
            message: err.message,
            detail: err.detail,
            request_id: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingStartRequest {
    /// Device that should become trusted.
    pub device_id: DeviceId,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingDto {
    pub id: PairingId,
    pub device_id: DeviceId,
    /// Six digit code displayed to the user on the *other* device.
    pub code: String,
    pub created_at: TimestampMs,
    pub expires_at: TimestampMs,
    pub confirmed: bool,
}

/// 待移出虚拟网的设备清单（G37）。
///
/// 放在 er-proto 而不是 er-server：控制面客户端要反序列化它，
/// 两边共用一个定义才不会出现「字段名对不上 → 静默解析失败」。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingRemovalsDto {
    pub device_ids: Vec<String>,
}

/// ack 请求：控制器处理完的设备。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AckRemovalsRequest {
    pub device_ids: Vec<String>,
}

/// 配对记录的**只读视图**（G34）。
///
/// 与 `PairingDto` 的区别：这里**不含 `code`**——配对码只在创建时返回一次，
/// 列表接口绝不能把它吐出来，否则「一次性」就名存实亡。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingSummaryDto {
    pub id: PairingId,
    pub device_id: DeviceId,
    pub confirmed: bool,
    /// 已经试错的次数，便于前端提示「还剩几次」。
    pub attempts: u32,
    pub created_at: TimestampMs,
    pub expires_at: TimestampMs,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingConfirmRequest {
    pub pairing_id: PairingId,
    pub code: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::Platform;

    #[test]
    fn session_state_terminal_flags() {
        assert!(SessionState::Ended.is_terminal());
        assert!(SessionState::Rejected.is_terminal());
        assert!(!SessionState::Active.is_terminal());
        assert!(!SessionState::Pending.is_terminal());
    }

    #[test]
    fn candidate_priority_order() {
        assert!(CandidateDto::priority_for("host") > CandidateDto::priority_for("srflx"));
        assert!(CandidateDto::priority_for("srflx") > CandidateDto::priority_for("relay"));
    }

    #[test]
    fn error_body_serialises_code() {
        let body: ErrorBody =
            er_core::error::EasyRemoteError::new(ErrorCode::DeviceOffline, "offline").into();
        let json = serde_json::to_string(&body).unwrap();
        assert!(json.contains("DEVICE_OFFLINE"));
        assert!(!json.contains("request_id"));
    }

    #[test]
    fn device_register_roundtrip() {
        let req = DeviceRegisterRequest {
            name: "MacBook".into(),
            capabilities: Capabilities::baseline(Platform::Macos),
            public_key: "AAAA".into(),
            os_version: "15.0".into(),
        };
        let json = serde_json::to_string(&req).unwrap();
        let back: DeviceRegisterRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back.name, req.name);
    }

    #[test]
    fn session_create_defaults_permissions() {
        let req: SessionCreateRequest = serde_json::from_str(
            r#"{"target_device_id":"dev_00000000000000000000000000","mode":"control"}"#,
        )
        .unwrap();
        assert!(req.permissions.is_none());
        assert!(req.reason.is_none());
    }
}

/// 客户端上报自身安全姿态（P2 加固）。
///
/// 服务端只把它写进审计（`client.posture`），不据此拦截——姿态是「线索」不是「闸门」，
/// 真正拦人的是签名与指纹。放在协议层是因为**两端都要用**这个结构（R6）。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct PostureRequest {
    /// 是否检测到调试器附加。
    #[serde(default)]
    pub debugger_attached: bool,
    /// 当前构建是否带调试符号（release 应 strip）。
    #[serde(default)]
    pub debug_symbols: bool,
}
