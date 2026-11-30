// TypeScript mirror of crates/er-proto/src/api.rs.
// Keep field names and wire casing identical to the Rust contract; every
// divergence must be fixed here rather than patched at the call site.

/** Unix timestamp in milliseconds (UTC). */
export type TimestampMs = number;

/** Cursor-paginated list (mirrors er_proto::api::Page). */
export interface Page<T> {
  items: T[];
  next_cursor?: string | null;
  has_more: boolean;
}

/** 128-bit identifier rendered as 26 Crockford base32 characters. */
export type Id = string;

// ---------------------------------------------------------------------------
// capability.rs
// ---------------------------------------------------------------------------

export type Platform = "windows" | "macos" | "linux" | "android" | "ios" | "web";

export interface EncoderCapability {
  codec: string;
  hardware: boolean;
  backend: string;
  max_width: number;
  max_height: number;
  max_fps: number;
}

export interface Capabilities {
  platform: Platform;
  os_version: string;
  arch: string;
  app_version: string;
  can_host: boolean;
  can_control: boolean;
  capture_backends: string[];
  encoders: EncoderCapability[];
  decoders: string[];
  audio_capture: boolean;
  audio_playback: boolean;
  clipboard_text: boolean;
  clipboard_image: boolean;
  file_transfer: boolean;
  gamepad: boolean;
  multiple_displays: boolean;
  hardware_cursor: boolean;
}

/** Permission bits granted to a controller for one session. */
export interface SessionPermissions {
  video: boolean;
  audio: boolean;
  input: boolean;
  clipboard: boolean;
  files: boolean;
  files_write: boolean;
}

export interface DisplayInfo {
  index: number;
  name: string;
  width: number;
  height: number;
  refresh_mhz: number;
  primary: boolean;
  scale_factor_milli: number;
}

// ---------------------------------------------------------------------------
// api.rs
// ---------------------------------------------------------------------------

export interface UserDto {
  id: Id;
  email: string;
  display_name: string;
  created_at: TimestampMs;
}

export interface DevicePinDto {
  pin: string;
  expires_in: number;
}

export interface ConnectParamsDto {
  host_virtual_ip?: string | null;
  gamestream_port: number;
  requires_pin: boolean;
  expires_at: TimestampMs;
}

// `ClientBootstrapDto` 与 `BootstrapFeatures` 已经删掉（2026-11-30）：
// 那是 `/api/v1/client/bootstrap` 的响应类型，**网页端从来不调这个接口**——
// 它只给客户端应用用。留在这里等于第二份定义，`er-proto/src/api.rs` 改了它不会跟着改。
// 需要看这个响应的形状，去看 `crates/er-proto/src/api.rs` 的 `ClientBootstrapDto`。

export interface CaptchaDto {
  captcha_id: string;
  /** base64 PNG；渲染用 data:image/png;base64,<...>。 */
  png_base64: string;
  expires_in: number;
}

export interface RegisterRequest {
  email: string;
  username?: string;
  password: string;
  display_name: string;
  captcha_id?: string;
  captcha_code?: string;
}

export interface LoginRequest {
  /** 邮箱或用户名。 */
  identifier: string;
  password: string;
  captcha_id?: string;
  captcha_code?: string;
  device_hint?: string | null;
}

export interface RefreshRequest {
  refresh_token: string;
}

export interface TokenPair {
  access_token: string;
  refresh_token: string;
  expires_in: number;
  refresh_expires_in: number;
  user: UserDto;
}

export interface DeviceRegisterRequest {
  name: string;
  capabilities: Capabilities;
  /** Base64 Ed25519 public key (32 bytes). */
  public_key: string;
  os_version?: string;
}

export interface DeviceDto {
  id: Id;
  user_id: Id;
  name: string;
  platform: Platform;
  app_version: string;
  online: boolean;
  last_seen: TimestampMs;
  created_at: TimestampMs;
  trusted: boolean;
  fingerprint: string;
  capabilities: Capabilities;
  /** 9 位设备码（账号内唯一）。 */
  device_code: string;
  /** 账号网段内的固定虚拟 IP。 */
  virtual_ip?: string | null;
  /** 连接策略：approval / password / unattended。 */
  policy: string;
  unattended: boolean;
  can_host: boolean;
}

export interface DeviceRegisterResponse {
  device: DeviceDto;
  device_token: string;
}

export interface DeviceUpdateRequest {
  name?: string | null;
  trusted?: boolean | null;
}

export type SessionState = "pending" | "approved" | "active" | "ended" | "rejected" | "expired";

export function isTerminalSessionState(state: SessionState): boolean {
  return state === "ended" || state === "rejected" || state === "expired";
}

export type SessionMode = "control" | "view" | "files";

export interface SessionCreateRequest {
  target_device_id: Id;
  permissions?: SessionPermissions | null;
  mode: SessionMode;
  reason?: string | null;
}

export interface SessionDto {
  id: Id;
  host_device_id: Id;
  controller_device_id: Id;
  controller_name: string;
  state: SessionState;
  mode: SessionMode;
  permissions: SessionPermissions;
  ticket?: string | null;
  created_at: TimestampMs;
  expires_at: TimestampMs;
  relay?: RelayAllocation | null;
  /**
   * 两端激活后上报的连接路径：`p2p`（直连）/ `relay`（中继）。
   *
   * 激活前为 null——这跟 `pathHintLabel` 的「候选提示」不是一回事：
   * 那个是交换候选时猜的，这个是真正连上之后两端确认的。
   */
  path_kind?: "p2p" | "relay" | null;
}

export interface SessionApproveRequest {
  pin?: string | null;
}

export interface SessionDenyRequest {
  reason: string;
}

/** ICE-style candidate descriptor (see CandidateDto in api.rs). */
export interface CandidateDto {
  /** "host" | "srflx" | "relay" */
  kind: string;
  address: string;
  priority: number;
  protocol: string;
  related?: string | null;
}

export function candidatePriorityFor(kind: string): number {
  switch (kind) {
    case "host":
      return 100;
    case "srflx":
      return 80;
    case "relay":
      return 10;
    default:
      return 1;
  }
}

export interface CandidateSubmitRequest {
  candidates: CandidateDto[];
}

export interface CandidateListDto {
  session_id: Id;
  candidates: CandidateDto[];
  generation: number;
}

export interface RelayAllocation {
  endpoint: string;
  /** Allocation tag carried in every relay datagram. */
  tag: number;
  token: string;
  expires_at: TimestampMs;
  max_kbps: number;
}

export interface RuntimeConfigDto {
  protocol_version: number;
  min_app_version: string;
  session_ticket_ttl_secs: number;
  require_approval: boolean;
  relay_enabled: boolean;
  clipboard_max_bytes: number;
  file_chunk_size: number;
  heartbeat_ms: number;
}

export interface VersionDto {
  latest_version: string;
  min_supported_version: string;
  protocol_version: number;
  release_notes_url: string;
}

export interface HealthDto {
  status: string;
  version: string;
  uptime_secs: number;
  database: string;
}

export interface ErrorBody {
  code: string;
  message: string;
  detail?: string | null;
  request_id?: string | null;
}

export interface PairingStartRequest {
  device_id: Id;
}

export interface PairingDto {
  id: Id;
  device_id: Id;
  code: string;
  created_at: TimestampMs;
  expires_at: TimestampMs;
  confirmed: boolean;
}

export interface PairingConfirmRequest {
  pairing_id: Id;
  code: string;
}

// ---------------------------------------------------------------------------
// control.rs — WebSocket signalling multiplexed inside framing::Frame.
// ---------------------------------------------------------------------------

export interface SignalHello {
  type: "hello";
  device_id: Id;
  device_token: string;
  protocol_version: number;
}

export interface SignalPing {
  type: "ping";
  nonce: number;
  sent_at_ms: number;
}

export interface SignalCandidatesOut {
  type: "candidates";
  session_id: Id;
  generation: number;
  candidates: CandidateDto[];
}

export interface SignalApprove {
  type: "approve";
  session_id: Id;
  pin: string | null;
}

export interface SignalReject {
  type: "reject";
  session_id: Id;
  reason: string;
}

export interface SignalEnd {
  type: "end";
  session_id: Id;
  reason: string;
}

export interface SignalResync {
  type: "resync";
}

export interface SignalBye {
  type: "bye";
}

export type SignalClientToServer =
  | SignalHello
  | SignalPing
  | SignalCandidatesOut
  | SignalApprove
  | SignalReject
  | SignalEnd
  | SignalResync
  | SignalBye;

export interface SignalWelcome {
  type: "welcome";
  device_id: Id;
  server_time_ms: number;
  heartbeat_ms: number;
  protocol_version: number;
}

export interface SignalPong {
  type: "pong";
  nonce: number;
  sent_at_ms: number;
  server_time_ms: number;
}

export interface SignalPresence {
  type: "presence";
  device_id: Id;
  online: boolean;
  last_seen_ms: number;
}

export interface SignalIncomingSession {
  type: "incoming_session";
  session: SessionDto;
}

export interface SignalSessionState {
  type: "session_state";
  session_id: Id;
  state: SessionState;
  permissions: SessionPermissions;
}

export interface SignalCandidatesIn {
  type: "candidates";
  session_id: Id;
  generation: number;
  candidates: CandidateDto[];
}

export interface SignalRelay {
  type: "relay";
  session_id: Id;
  relay: RelayAllocation;
}

export interface SignalError {
  type: "error";
  code: string;
  message: string;
  fatal: boolean;
}

export interface SignalKicked {
  type: "kicked";
  reason: string;
}

export type SignalServerToClient =
  | SignalWelcome
  | SignalPong
  | SignalPresence
  | SignalIncomingSession
  | SignalSessionState
  | SignalCandidatesIn
  | SignalRelay
  | SignalError
  | SignalKicked;

// ---------------------------------------------------------------------------
// Additional request payloads used by the console.
// ---------------------------------------------------------------------------

/**
 * Change-password payload. TODO(G34): crates/er-proto/src/api.rs does not define
 * a password-change request yet; the shape below is the console's proposal and
 * is marked "未接入" until the contract grows the corresponding DTO.
 */
export interface ChangePasswordRequest {
  current_password: string;
  new_password: string;
}

/** File transfer handle. TODO(G4): no file DTO exists in the control-plane contract. */
export interface FileTransferDto {
  id: Id;
  session_id: Id;
  name: string;
  size: number;
  direction: "upload" | "download";
  transferred: number;
  state: "queued" | "active" | "done" | "failed" | "cancelled";
  error?: string | null;
}

export interface SessionHistoryQuery {
  limit?: number;
  before?: TimestampMs;
  device_id?: Id;
}

export const PLATFORM_LABEL: Record<Platform, string> = {
  windows: "Windows",
  macos: "macOS",
  linux: "Linux",
  android: "Android",
  ios: "iOS",
  web: "Web",
};

export const SESSION_MODE_LABEL: Record<SessionMode, string> = {
  control: "远程控制",
  view: "仅观看",
  files: "文件传输",
};

/** 轮换网络密钥后的结果（见 POST /api/v1/networks/rotate）。 */
export interface NetworkRotateDto {
  network_name: string;
  version: number;
  /** 轮换时间；客户端据此判断自己是不是还拿着旧密钥。 */
  rotated_at: TimestampMs;
}
