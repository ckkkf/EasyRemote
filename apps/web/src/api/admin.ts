// 运营后台客户端（P10-T3）。
//
// 与用户域客户端**完全分开**：
// * 走 `/admin/*`，不带 `/api/v1` 前缀；
// * 自己的令牌存储（sessionStorage 里单独一个键），不碰用户 auth bridge；
// * **默认只读**：所有写操作必须显式 `{ confirmed: true }`，否则客户端直接拒绝——
//   这样「忘记二次确认」会变成测试失败，而不是线上误操作。

import { ApiError, parseErrorBody, toApiError } from "./errors";

const TOKEN_KEY = "easyremote.admin.token";

let baseUrl = "";
let token: string | null = null;

export function configureAdmin(base: string): void {
  baseUrl = base.replace(/\/$/, "");
}

export function setAdminToken(value: string | null): void {
  token = value;
  if (typeof sessionStorage !== "undefined") {
    if (value) sessionStorage.setItem(TOKEN_KEY, value);
    else sessionStorage.removeItem(TOKEN_KEY);
  }
}

export function adminToken(): string | null {
  if (token) return token;
  if (typeof sessionStorage !== "undefined") {
    token = sessionStorage.getItem(TOKEN_KEY);
  }
  return token;
}

export function resetAdminForTests(): void {
  token = null;
  baseUrl = "";
}

async function call<T>(
  method: string,
  path: string,
  body?: unknown,
): Promise<T> {
  const headers: Record<string, string> = { "content-type": "application/json" };
  const current = adminToken();
  if (current) headers.authorization = `Bearer ${current}`;
  const response = await fetch(`${baseUrl}${path}`, {
    method,
    headers,
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await response.text();
  if (!response.ok) {
    throw parseErrorBody(response.status, text);
  }
  return (text ? JSON.parse(text) : null) as T;
}

/// 写操作必须显式确认；没确认就是编程错误。
export interface WriteOptions {
  confirmed: boolean;
}

function requireConfirmation(options: WriteOptions): void {
  if (!options.confirmed) {
    throw new ApiError({
      kind: "http",
      status: 400,
      erCode: "ER-9008",
      serverMessage: "写操作需要二次确认",
    });
  }
}

export interface AdminSessionDto {
  token: string;
  expires_in: number;
}

export interface AdminUserDto {
  id: string;
  email: string;
  username: string;
  display_name: string;
  status: string;
  created_at: number;
}

export interface AdminSessionRow {
  id: string;
  host_device_id: string;
  controller_device_id: string;
  state: string;
  created_at: number;
}

export interface AdminAuditRow {
  id: string;
  at: number;
  action: string;
  target?: string | null;
}

export interface PageDto<T> {
  items: T[];
  has_more: boolean;
  next_cursor?: string | null;
}

export const adminApi = {
  /// 用引导令牌换短命 admin 令牌。
  async login(bootstrapToken: string, operator: string): Promise<AdminSessionDto> {
    const session = await call<AdminSessionDto>("POST", "/admin/session", {
      bootstrap_token: bootstrapToken,
      operator,
    });
    setAdminToken(session.token);
    return session;
  },

  logout(): void {
    setAdminToken(null);
  },

  user: (id: string) => call<AdminUserDto>("GET", `/admin/users/${encodeURIComponent(id)}`),

  sessions: (limit = 20) =>
    call<PageDto<AdminSessionRow>>("GET", `/admin/sessions?limit=${limit}`),

  audit: (action?: string, limit = 20) =>
    call<PageDto<AdminAuditRow>>(
      "GET",
      `/admin/audit?limit=${limit}${action ? `&action=${encodeURIComponent(action)}` : ""}`,
    ),

  /// 封禁 / 解封：必须二次确认。
  async setUserStatus(
    id: string,
    action: "ban" | "unban",
    options: WriteOptions,
  ): Promise<void> {
    requireConfirmation(options);
    await call<void>("POST", `/admin/users/${encodeURIComponent(id)}/${action}`);
  },

  /// 强制撤销设备：必须二次确认。
  async revokeDevice(id: string, options: WriteOptions): Promise<void> {
    requireConfirmation(options);
    await call<void>("POST", `/admin/devices/${encodeURIComponent(id)}/revoke`);
  },

  /// 发布版本策略：必须二次确认。
  async publishVersion(
    body: {
      platform: string;
      min_supported_version: string;
      latest_version: string;
      rollout_percent: number;
    },
    options: WriteOptions,
  ): Promise<void> {
    requireConfirmation(options);
    await call<void>("POST", "/admin/version", body);
  },

  /// 发布更新产物（P10-T6）：服务端会做版本号与 sha256 的格式校验。
  async publishRelease(
    body: {
      platform: string;
      version: string;
      url: string;
      sha256: string;
      signature: string;
      notes_url?: string | null;
    },
    options: WriteOptions,
  ): Promise<void> {
    requireConfirmation(options);
    await call<void>("POST", "/admin/releases", body);
  },

  /// 运行期开关：必须二次确认。
  async setSwitch(name: string, enabled: boolean, options: WriteOptions): Promise<void> {
    requireConfirmation(options);
    await call<void>("POST", "/admin/switches", { name, enabled });
  },
};

export { toApiError };
