// Typed endpoint bindings. Every function maps 1:1 to a route of the
// control-plane contract in crates/er-proto/src/api.rs.
//
// Routes the Rust contract does not pin down yet are marked TODO(api): the UI
// treats their failures as "未接入/不可用" instead of pretending success.

import { http } from "./http";
import type {
  CandidateListDto,
  CandidateSubmitRequest,
  ChangePasswordRequest,
  DeviceDto,
  DeviceRegisterRequest,
  DeviceRegisterResponse,
  DeviceUpdateRequest,
  HealthDto,
  Id,
  LoginRequest,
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
  register: (body: RegisterRequest) => http.post<TokenPair>("/auth/register", body, { auth: false }),
  login: (body: LoginRequest) => http.post<TokenPair>("/auth/login", body, { auth: false }),
  refresh: (refreshToken: string) =>
    http.post<TokenPair>("/auth/refresh", { refresh_token: refreshToken }, { auth: false }),
  logout: (refreshToken: string | null) =>
    http.post<void>("/auth/logout", { refresh_token: refreshToken }),
  me: () => http.get<UserDto>("/me"),
  /**
   * TODO(api): no password-change DTO in er-proto yet. The console sends the
   * proposed shape and reports ER-9006 / 404 verbatim when the route is absent.
   */
  changePassword: (body: ChangePasswordRequest) => http.post<void>("/auth/password", body),
};

export const devicesApi = {
  list: () => http.get<DeviceDto[]>("/devices"),
  register: (body: DeviceRegisterRequest) => http.post<DeviceRegisterResponse>("/devices", body),
  update: (id: Id, body: DeviceUpdateRequest) =>
    http.patch<DeviceDto>(`/devices/${enc(id)}`, body),
  remove: (id: Id) => http.del<void>(`/devices/${enc(id)}`),
};

export const pairingsApi = {
  start: (body: PairingStartRequest) => http.post<PairingDto>("/pairings", body),
  confirm: (body: PairingConfirmRequest) => http.post<PairingDto>("/pairings/confirm", body),
  /** TODO(api): listing existing pairings is not described in api.rs. */
  list: () => http.get<PairingDto[]>("/pairings"),
};

export const sessionsApi = {
  create: (body: SessionCreateRequest) => http.post<SessionDto>("/sessions", body),
  /** TODO(api): contract implies a read route but does not name it. */
  get: (id: Id) => http.get<SessionDto>(`/sessions/${enc(id)}`),
  approve: (id: Id, body: SessionApproveRequest) =>
    http.post<SessionDto>(`/sessions/${enc(id)}/approve`, body),
  deny: (id: Id, body: SessionDenyRequest) =>
    http.post<SessionDto>(`/sessions/${enc(id)}/deny`, body),
  end: (id: Id, reason: string) =>
    http.post<SessionDto>(`/sessions/${enc(id)}/end`, { reason }),
  candidates: (id: Id) =>
    http.get<CandidateListDto>(`/sessions/${enc(id)}/candidates`),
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
