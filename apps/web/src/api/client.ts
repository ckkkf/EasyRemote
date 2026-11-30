// Typed endpoint bindings. Every function maps 1:1 to a route of the
// control-plane contract in crates/er-proto/src/api.rs.
//
// Routes the Rust contract does not pin down yet are marked TODO(G34): the UI
// treats their failures as "未接入/不可用" instead of pretending success.

import { http } from "./http";
import type {
  CandidateListDto,
  CaptchaDto,
  CandidateSubmitRequest,
  ChangePasswordRequest,
  DeviceDto,
  DeviceRegisterRequest,
  DeviceRegisterResponse,
  DeviceUpdateRequest,
  HealthDto,
  Id,
  LoginRequest,
  NetworkRotateDto,
  Page,
  PairingConfirmRequest,
  PairingDto,
  PairingStartRequest,
  RegisterRequest,
  RelayAllocation,
  RuntimeConfigDto,
  SessionApproveRequest,
  SessionCreateRequest,
  SessionDenyRequest,
  SessionDto,
  SessionHistoryQuery,
  TokenPair,
  UserDto,
  VersionDto,
} from "./types";

const enc = encodeURIComponent;

export const authApi = {
  /** 图形验证码：一次请求拿到 id 与 PNG。 */
  captcha: () => http.post<CaptchaDto>("/auth/captcha", undefined, { auth: false }),
  register: (body: RegisterRequest) => http.post<TokenPair>("/auth/register", body, { auth: false }),
  login: (body: LoginRequest) => http.post<TokenPair>("/auth/login", body, { auth: false }),
  refresh: (refreshToken: string) =>
    http.post<TokenPair>("/auth/refresh", { refresh_token: refreshToken }, { auth: false }),
  logout: (refreshToken: string | null) =>
    http.post<void>("/auth/logout", { refresh_token: refreshToken }),
  me: () => http.get<UserDto>("/me"),
  /**
   * 改密：服务端会验旧口令，成功后**撤销该账号全部 refresh token**，
   * 所以调用方拿到 204 后应让用户重新登录。
   */
  changePassword: (body: ChangePasswordRequest) =>
    http.put<void>("/me/password", body),
};

export const devicesApi = {
  list: (query: { limit?: number; cursor?: string | null } = {}) => {
    const params = new URLSearchParams();
    if (query.limit !== undefined) params.set("limit", String(query.limit));
    if (query.cursor) params.set("cursor", query.cursor);
    const suffix = params.toString();
    return http.get<Page<DeviceDto>>(`/devices${suffix ? `?${suffix}` : ""}`);
  },
  register: (body: DeviceRegisterRequest) => http.post<DeviceRegisterResponse>("/devices", body),
  update: (id: Id, body: DeviceUpdateRequest) =>
    http.patch<DeviceDto>(`/devices/${enc(id)}`, body),
  remove: (id: Id) => http.del<void>(`/devices/${enc(id)}`),
};

export const pairingsApi = {
  start: (body: PairingStartRequest) => http.post<PairingDto>("/pairings", body),
  confirm: (body: PairingConfirmRequest) => http.post<PairingDto>("/pairings/confirm", body),
  /**
   * 列出配对记录。
   *
   * 服务端 2026-11-30 已上线 `GET /api/v1/pairings`（游标倒序分页，**不含配对码**），
   * 所以这里不再是「猜的路由」。但控制台**还没有展示配对列表的界面**，
   * 因此这个方法目前没有调用方——有界面时接上即可。
   */
  list: () => http.get<PairingDto[]>("/pairings"),
};

export const sessionsApi = {
  create: (body: SessionCreateRequest) => http.post<SessionDto>("/sessions", body),
  /** TODO(G34): contract implies a read route but does not name it. */
  get: (id: Id) => http.get<SessionDto>(`/sessions/${enc(id)}`),
  approve: (id: Id, body: SessionApproveRequest) =>
    http.post<SessionDto>(`/sessions/${enc(id)}/approve`, body),
  deny: (id: Id, body: SessionDenyRequest) =>
    http.post<SessionDto>(`/sessions/${enc(id)}/deny`, body),
  end: (id: Id, reason: string) =>
    http.post<SessionDto>(`/sessions/${enc(id)}/end`, { reason }),
  candidates: (id: Id) =>
    http.get<CandidateListDto>(`/sessions/${enc(id)}/candidates`),
  /**
   * 提交本端候选。
   *
   * **没有调用方**：浏览器主控端走的是媒体桥（WebSocket 拉流），
   * 不做 ICE 候选交换——那是原生客户端的 P2P 路径。
   * 留着是因为服务端接口在，将来浏览器若支持 WebRTC 会用到。
   */
  submitCandidates: (id: Id, body: CandidateSubmitRequest) =>
    http.post<CandidateListDto>(`/sessions/${enc(id)}/candidates`, body),
  /**
   * Allocation mutates server state (a new relay tag is reserved and both
   * peers are notified), so the route is POST, matching
   * crates/er-server/src/routes/mod.rs. The same allocation also arrives over
   * the WebSocket as SignalServerToClient::Relay.
   */
  relay: (id: Id) => http.post<RelayAllocation>(`/sessions/${enc(id)}/relay`),
  history: (query: SessionHistoryQuery = {}) => {
    const params = new URLSearchParams();
    if (query.limit !== undefined) params.set("limit", String(query.limit));
    if (query.before !== undefined) params.set("before", String(query.before));
    if (query.device_id !== undefined) params.set("device_id", query.device_id);
    const suffix = params.toString();
    return http.get<SessionDto[] | { sessions: SessionDto[] }>(
      `/sessions/history${suffix ? `?${suffix}` : ""}`,
    );
  },
};

/** History responses may be a bare array or wrapped; normalise defensively. */
export function unwrapHistory(payload: SessionDto[] | { sessions: SessionDto[] }): SessionDto[] {
  if (Array.isArray(payload)) return payload;
  if (payload && Array.isArray(payload.sessions)) return payload.sessions;
  return [];
}

export const systemApi = {
  config: () => http.get<RuntimeConfigDto>("/config"),
  version: () => http.get<VersionDto>("/version"),
  /** Short timeout: the shell probes this on every route. */
  health: (signal?: AbortSignal) =>
    http.get<HealthDto>("/healthz", { auth: false, timeoutMs: 4000, signal }),
};

/**
 * 网络密钥轮换（POST /api/v1/networks/rotate）。
 *
 * **这是有破坏性的操作**：轮换后旧密钥立刻失效，**该账号下所有设备都要重新
 * bootstrap 入网**——正在跑的会话会断。所以界面必须先讲清后果再让人点。
 */
export const networksApi = {
  rotate: () => http.post<NetworkRotateDto>("/api/v1/networks/rotate", {}),
};
