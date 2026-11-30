// ER-code registry mirrored from crates/er-core/src/error.rs.
//
// Every user-visible failure is rendered through this module so that the web
// console never invents messages for codes the backend owns.

export interface ErrorCodeEntry {
  /** Numeric part of the ER-code, e.g. 2002. */
  number: number;
  /** SCREAMING_SNAKE token used on the wire by serde. */
  token: string;
  /** Canonical ER-code string, e.g. "ER-2002". */
  er: string;
  /** Simplified Chinese text shown to the operator. */
  zh: string;
  /** Mirrors ErrorCode::retryable in er-core. */
  retryable: boolean;
}

type Entry = [token: string, number: number, zh: string];

const RETRYABLE = new Set([
  1005, 3001, 3002, 3003, 3004, 3010, 4003, 5005, 5007, 6009, 6010, 8004, 9001, 9007,
]);

const ENTRIES: Entry[] = [
  // 1xxx auth
  ["AUTH_INVALID_CREDENTIALS", 1001, "邮箱或密码不正确"],
  ["AUTH_TOKEN_EXPIRED", 1002, "登录状态已过期，请重新登录"],
  ["AUTH_TOKEN_INVALID", 1003, "登录凭证无效，请重新登录"],
  ["AUTH_REFRESH_REUSE", 1004, "检测到刷新令牌被重复使用，已强制下线"],
  ["AUTH_RATE_LIMITED", 1005, "尝试过于频繁，请稍后再试"],
  ["AUTH_PASSWORD_POLICY", 1006, "密码强度不足：至少 10 位，并同时包含字母与数字"],
  ["AUTH_EMAIL_TAKEN", 1007, "该邮箱已被注册"],
  ["AUTH_FORBIDDEN", 1008, "没有执行该操作的权限"],
  ["AUTH_USERNAME_TAKEN", 1009, "这个用户名已被占用"],
  ["AUTH_CAPTCHA_INVALID", 1010, "验证码错误或已过期，请换一张"],
  ["AUTH_SIGNATURE_INVALID", 1011, "请求签名校验失败，请重新登录"],
  ["CLIENT_VERSION_TOO_OLD", 1012, "客户端版本过旧，请升级后使用"],
  // 2xxx device
  ["DEVICE_NOT_FOUND", 2001, "设备不存在或已解绑"],
  ["DEVICE_OFFLINE", 2002, "目标设备当前离线"],
  ["DEVICE_REVOKED", 2003, "设备凭证已被吊销，请重新注册"],
  ["DEVICE_KEY_MISMATCH", 2004, "设备公钥不匹配"],
  ["DEVICE_ALREADY_BOUND", 2005, "该设备已绑定到其他账号"],
  ["UNATTENDED_DISABLED", 2010, "服务端已关闭无人值守模式"],
  ["DEVICE_QUOTA_EXCEEDED", 2011, "该账号下的设备数已达上限，请先移除不用的设备"],
  ["DEVICE_PIN_MISSING", 2012, "被控端当前没有连接码（免密模式）"],
  ["PAIRING_CODE_INVALID", 2006, "配对码不正确"],
  ["PAIRING_EXPIRED", 2007, "配对已过期，请重新生成"],
  ["PAIRING_DENIED", 2008, "对方拒绝了配对请求"],
  ["PAIRING_TOO_MANY_ATTEMPTS", 2009, "配对尝试次数过多，请稍后再试"],
  // 3xxx network
  ["NET_NO_CANDIDATE_PAIR", 3001, "未能找到可用的网络候选路径"],
  ["NET_STUN_TIMEOUT", 3002, "STUN 服务器响应超时"],
  ["NET_HOLE_PUNCH_FAILED", 3003, "打洞失败：双方可能都位于对称型 NAT 之后"],
  ["NET_RELAY_UNAVAILABLE", 3004, "中继服务不可用"],
  ["NET_RELAY_REJECTED", 3005, "中继拒绝了本次会话"],
  ["NET_UNSUPPORTED_ADDRESS_FAMILY", 3006, "不支持的地址族"],
  ["NET_SESSION_MISMATCH", 3007, "会话与网络路径不匹配"],
  ["NET_PACKET_AUTH_FAILED", 3008, "数据包认证失败"],
  ["NET_MTU_EXCEEDED", 3009, "超过链路 MTU 限制"],
  ["NET_PATH_DEGRADED", 3010, "网络路径质量下降"],
  // 4xxx session
  ["SESSION_NOT_FOUND", 4001, "会话不存在"],
  ["SESSION_EXPIRED", 4002, "会话已过期"],
  ["SESSION_ALREADY_ACTIVE", 4003, "该设备已有进行中的会话"],
  ["SESSION_REJECTED_BY_HOST", 4004, "对方拒绝了连接请求"],
  ["SESSION_TICKET_INVALID", 4005, "会话票据无效"],
  ["SESSION_PERMISSION_DENIED", 4006, "缺少会话所需的权限"],
  ["SESSION_HANDSHAKE_FAILED", 4007, "会话握手失败"],
  ["SESSION_VERSION_MISMATCH", 4008, "客户端版本不兼容，请升级后重试"],
  // 5xxx media
  ["MEDIA_CAPTURE_PERMISSION", 5001, "屏幕录制权限被拒绝"],
  ["MEDIA_CAPTURE_UNAVAILABLE", 5002, "屏幕采集不可用"],
  ["MEDIA_DISPLAY_NOT_FOUND", 5003, "未找到指定的显示器"],
  ["MEDIA_ENCODER_UNAVAILABLE", 5004, "编码器不可用"],
  ["MEDIA_ENCODER_FAILED", 5005, "视频编码失败"],
  ["MEDIA_DECODER_UNAVAILABLE", 5006, "解码器不可用"],
  ["MEDIA_DECODER_FAILED", 5007, "视频解码失败"],
  ["MEDIA_UNSUPPORTED_FORMAT", 5008, "不支持的媒体格式"],
  ["MEDIA_PROFILE_UNSUPPORTED", 5009, "不支持的画质配置"],
  // 6xxx files
  ["FILE_ACCESS_DENIED", 6001, "文件访问被拒绝"],
  ["FILE_NOT_FOUND", 6002, "文件不存在"],
  ["FILE_ALREADY_EXISTS", 6003, "目标文件已存在"],
  ["FILE_PATH_INVALID", 6004, "文件路径不合法"],
  ["FILE_TOO_LARGE", 6005, "文件超过大小限制"],
  ["FILE_SPACE_INSUFFICIENT", 6006, "磁盘空间不足"],
  ["FILE_HASH_MISMATCH", 6007, "文件校验失败（哈希不一致）"],
  ["FILE_TRANSFER_ABORTED", 6008, "传输已中止"],
  ["FILE_TRANSFER_TIMEOUT", 6009, "传输超时"],
  ["FILE_CHUNK_OUT_OF_ORDER", 6010, "分片乱序"],
  // 7xxx clipboard
  ["CLIPBOARD_SYNC_DISABLED", 7001, "剪贴板同步已关闭"],
  ["CLIPBOARD_PERMISSION_DENIED", 7002, "剪贴板权限被拒绝"],
  ["CLIPBOARD_PAYLOAD_TOO_LARGE", 7003, "剪贴板内容超过大小限制"],
  ["CLIPBOARD_UNSUPPORTED_FORMAT", 7004, "不支持的剪贴板格式"],
  // 8xxx input
  ["INPUT_PERMISSION_DENIED", 8001, "输入控制权限被拒绝"],
  ["INPUT_INJECTION_FAILED", 8002, "输入注入失败"],
  ["INPUT_UNSUPPORTED_EVENT", 8003, "不支持的输入事件"],
  ["INPUT_RATE_LIMITED", 8004, "输入事件过于频繁"],
  // 9xxx internal
  ["INTERNAL_ERROR", 9001, "服务器内部错误"],
  ["INTERNAL_STORAGE", 9002, "存储层错误"],
  ["CONFIG_INVALID", 9003, "配置不合法"],
  ["CONFIG_MISSING", 9004, "缺少配置项"],
  ["NOT_IMPLEMENTED", 9006, "服务端尚未实现该功能"],
  ["CANCELLED", 9007, "操作已取消"],
  ["REQUEST_INVALID", 9008, "请求参数不合法"],
  ["ROUTE_NOT_FOUND", 9009, "这个接口不存在（可能是版本不匹配）"],
];

export const ERROR_CODES: ErrorCodeEntry[] = ENTRIES.map(([token, number, zh]) => ({
  number,
  token,
  er: `ER-${number}`,
  zh,
  retryable: RETRYABLE.has(number),
}));

const BY_TOKEN = new Map<string, ErrorCodeEntry>();
const BY_ER = new Map<string, ErrorCodeEntry>();
const BY_NUMBER = new Map<number, ErrorCodeEntry>();
for (const entry of ERROR_CODES) {
  BY_TOKEN.set(entry.token, entry);
  BY_ER.set(entry.er, entry);
  BY_NUMBER.set(entry.number, entry);
}

/** Block-level fallback text; used when a code is not in the local registry. */
export function blockHint(number: number): string {
  if (number >= 1000 && number < 2000) return "认证与授权失败";
  if (number >= 2000 && number < 3000) return "设备或配对失败";
  if (number >= 3000 && number < 4000) return "网络连接失败";
  if (number >= 4000 && number < 5000) return "会话建立失败";
  if (number >= 5000 && number < 6000) return "媒体管线失败";
  if (number >= 6000 && number < 7000) return "文件传输失败";
  if (number >= 7000 && number < 8000) return "剪贴板同步失败";
  if (number >= 8000 && number < 9000) return "输入注入失败";
  return "服务器内部错误";
}

export function lookupByToken(token: string | null | undefined): ErrorCodeEntry | undefined {
  if (!token) return undefined;
  const normalized = token.trim().toUpperCase().replace(/-/g, "_");
  return BY_TOKEN.get(normalized);
}

export function lookupByEr(er: string | null | undefined): ErrorCodeEntry | undefined {
  if (!er) return undefined;
  return BY_ER.get(er.trim().toUpperCase());
}

export function lookupByNumber(number: number): ErrorCodeEntry | undefined {
  return BY_NUMBER.get(number);
}

export type ApiErrorKind = "http" | "network" | "timeout" | "aborted" | "parse";

export interface ApiErrorInit {
  kind: ApiErrorKind;
  status?: number;
  token?: string | null;
  erCode?: string | null;
  serverMessage?: string | null;
  detail?: string | null;
  requestId?: string | null;
  retryable?: boolean;
  path?: string;
}

const LOCAL_TEXT: Record<Exclude<ApiErrorKind, "http">, string> = {
  network: "无法连接到 EasyRemote 服务，请确认本机 8787 端口上的服务已启动",
  timeout: "请求超时：服务未在限定时间内响应",
  aborted: "请求已取消",
  parse: "服务返回了无法解析的响应",
};

/**
 * Normalised failure for every network call. UI code must render
 * `userMessage` (already localised) and may surface `erCode` / `requestId`.
 */
export class ApiError extends Error {
  readonly kind: ApiErrorKind;
  readonly status?: number;
  readonly token?: string | null;
  readonly erCode?: string | null;
  readonly serverMessage?: string | null;
  readonly detail?: string | null;
  readonly requestId?: string | null;
  readonly retryable: boolean;
  readonly path?: string;

  constructor(init: ApiErrorInit) {
    const entry = lookupByToken(init.token) ?? lookupByEr(init.erCode);
    const erCode = init.erCode ?? entry?.er ?? (init.status ? `HTTP-${init.status}` : undefined);
    super(init.serverMessage ?? entry?.zh ?? (init.kind === "http" ? `请求失败（HTTP ${init.status ?? 0}）` : LOCAL_TEXT[init.kind]));
    this.name = "ApiError";
    this.kind = init.kind;
    this.status = init.status;
    this.token = init.token ?? entry?.token;
    this.erCode = erCode;
    this.serverMessage = init.serverMessage ?? undefined;
    this.detail = init.detail ?? undefined;
    this.requestId = init.requestId ?? undefined;
    this.retryable = init.retryable ?? entry?.retryable ?? (init.kind === "network" || init.kind === "timeout");
    this.path = init.path;
  }

  /**
   * 服务端建议等多久再试（秒），来自 `detail` 里的 `retry_after=<秒>`。
   *
   * 服务端从 2026-11-30 起**对所有可重试的码**都会带这个值（以前只有限流带），
   * 所以这里不能只对 1005 解析。文案只在限流时改写——「设备离线」后面跟一句
   * 「请 1 秒后再试」很怪，但 UI 仍然可以拿这个数做倒计时。
   */
  get retryAfterSeconds(): number | null {
    const match = /retry_after=(\d+)/.exec(this.detail ?? "");
    if (!match) return null;
    const seconds = Number(match[1]);
    return Number.isFinite(seconds) && seconds > 0 ? seconds : null;
  }

  /** Localised sentence: ER-registry text, falling back to the server message. */
  get userMessage(): string {
    const entry = lookupByToken(this.token) ?? lookupByEr(this.erCode);
    const wait = this.retryAfterSeconds;
    // 限流是唯一「把秒数写进句子」的场景：其余码的文案里没有「稍后」。
    if (entry && wait !== null && entry.number === 1005) {
      return `操作太频繁，请 ${wait} 秒后再试`;
    }
    if (entry) return entry.zh;
    if (this.serverMessage) return this.serverMessage;
    if (this.kind === "http") return `请求失败（HTTP ${this.status ?? 0}）`;
    return LOCAL_TEXT[this.kind];
  }

  /** Short stable identifier for support tickets, e.g. "ER-2002". */
  get displayCode(): string {
    return this.erCode ?? this.token ?? "LOCAL";
  }

  toJSON(): Record<string, unknown> {
    return {
      kind: this.kind,
      status: this.status,
      erCode: this.erCode,
      token: this.token,
      message: this.message,
      requestId: this.requestId,
      path: this.path,
    };
  }
}

export function isApiError(value: unknown): value is ApiError {
  return value instanceof ApiError;
}

export function toApiError(value: unknown): ApiError {
  if (value instanceof ApiError) return value;
  if (value instanceof DOMException && value.name === "AbortError") {
    return new ApiError({ kind: "aborted" });
  }
  if (value instanceof Error) {
    return new ApiError({ kind: "network", serverMessage: value.message });
  }
  return new ApiError({ kind: "network" });
}

/** Parse an ErrorBody / arbitrary HTTP error payload into an ApiError. */
export function parseErrorBody(
  status: number,
  bodyText: string,
  requestId?: string | null,
  path?: string,
): ApiError {
  let token: string | null = null;
  let serverMessage: string | null = null;
  let detail: string | null = null;
  let bodyRequestId: string | null = null;

  if (bodyText.trim().length > 0) {
    try {
      const parsed = JSON.parse(bodyText) as Record<string, unknown>;
      if (typeof parsed.code === "string") token = parsed.code;
      if (typeof parsed.message === "string") serverMessage = parsed.message;
      if (typeof parsed.detail === "string") detail = parsed.detail;
      if (typeof parsed.request_id === "string") bodyRequestId = parsed.request_id;
    } catch {
      // Non-JSON bodies are common for proxy failures; keep the status only.
    }
  }

  const entry = lookupByToken(token);
  if (!entry && token && /^ER-\d{4}$/i.test(token)) {
    const byEr = lookupByEr(token);
    if (byEr) token = byEr.token;
  }

  return new ApiError({
    kind: "http",
    status,
    token,
    serverMessage,
    detail,
    requestId: bodyRequestId ?? requestId ?? null,
    path,
  });
}
