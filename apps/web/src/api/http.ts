// Strict fetch wrapper for the EasyRemote control plane.
//
// Responsibilities kept in one place so call sites stay dumb:
// * base URL + JSON codec,
// * per-request correlation id (sent as X-Request-Id, echoed on errors),
// * timeout and cancellation,
// * one automatic refresh-and-retry on 401,
// * normalisation of every failure into ApiError.

import type { TokenPair } from "./types";
import { ApiError, parseErrorBody, toApiError } from "./errors";

export interface HttpConfig {
  /** Base URL including the version prefix, e.g. "/api/v1". */
  baseUrl: string;
  defaultTimeoutMs: number;
}

const DEFAULT_CONFIG: HttpConfig = {
  baseUrl: "/api/v1",
  defaultTimeoutMs: 15_000,
};

let config: HttpConfig = { ...DEFAULT_CONFIG };

/** Bridge implemented by the auth store; kept as an interface to avoid a cycle. */
export interface AuthBridge {
  getAccessToken(): string | null;
  getRefreshToken(): string | null;
  applyTokenPair(pair: TokenPair): void;
  clearSession(): void;
  onUnauthorized?(): void;
}

let authBridge: AuthBridge | null = null;
let refreshing: Promise<TokenPair> | null = null;

/**
 * Session endpoints are device-scoped on the control plane: creating, approving
 * or ending a session authenticates the calling device, not the account. The
 * console registers itself as a Web device, so those calls carry the device
 * token while the rest of the console uses the account token.
 */
let deviceTokenProvider: (() => string | null) | null = null;

export function setDeviceTokenProvider(provider: (() => string | null) | null): void {
  deviceTokenProvider = provider;
}

function requiresDeviceToken(path: string): boolean {
  return path === "/sessions" || path.startsWith("/sessions/");
}

export function configureHttp(partial: Partial<HttpConfig>): void {
  config = { ...config, ...partial };
}

export function setAuthBridge(bridge: AuthBridge | null): void {
  authBridge = bridge;
}

export function resetHttpForTests(): void {
  config = { ...DEFAULT_CONFIG };
  authBridge = null;
  refreshing = null;
}

export function apiBaseUrl(): string {
  return config.baseUrl;
}

/** Bearer token of the current session, used by transports outside apiRequest. */
export function currentAccessToken(): string | null {
  return authBridge?.getAccessToken() ?? null;
}

export type HttpMethod = "GET" | "POST" | "PATCH" | "DELETE" | "PUT";

export interface RequestOptions {
  method?: HttpMethod;
  body?: unknown;
  /** Attach the bearer token (default true). */
  auth?: boolean;
  /** Explicit bearer token, overriding the account/device default. */
  token?: string;
  timeoutMs?: number;
  signal?: AbortSignal;
  headers?: Record<string, string>;
  /** Internal: prevents a second refresh attempt. */
  retryOn401?: boolean;
}

export interface RawResponse<T> {
  data: T;
  status: number;
  requestId: string;
}

function newRequestId(): string {
  const cryptoObj = globalThis.crypto;
  if (cryptoObj && typeof cryptoObj.randomUUID === "function") {
    return `req_${cryptoObj.randomUUID()}`;
  }
  return `req_${Date.now().toString(36)}${Math.random().toString(36).slice(2, 10)}`;
}

function isAuthEndpoint(path: string): boolean {
  return path.startsWith("/auth/");
}

function encodeBody(body: unknown, headers: Headers): BodyInit | undefined {
  if (body === undefined || body === null) return undefined;
  if (body instanceof FormData) return body;
  if (typeof body === "string") {
    if (!headers.has("content-type")) headers.set("content-type", "text/plain;charset=utf-8");
    return body;
  }
  headers.set("content-type", "application/json");
  return JSON.stringify(body);
}

async function executeRefresh(): Promise<TokenPair> {
  const bridge = authBridge;
  const refreshToken = bridge?.getRefreshToken();
  if (!bridge || !refreshToken) {
    throw new ApiError({ kind: "http", status: 401, token: "AUTH_TOKEN_INVALID" });
  }
  const requestId = newRequestId();
  let response: Response;
  try {
    response = await fetch(`${config.baseUrl}/auth/refresh`, {
      method: "POST",
      headers: { "content-type": "application/json", "x-request-id": requestId },
      body: JSON.stringify({ refresh_token: refreshToken }),
    });
  } catch (err) {
    throw toApiError(err);
  }
  const text = await response.text();
  if (!response.ok) {
    throw parseErrorBody(response.status, text, response.headers.get("x-request-id") ?? requestId, "/auth/refresh");
  }
  let pair: TokenPair;
  try {
    pair = JSON.parse(text) as TokenPair;
  } catch {
    throw new ApiError({ kind: "parse", status: response.status, requestId });
  }
  bridge.applyTokenPair(pair);
  return pair;
}

/** Single-flight refresh shared by concurrent 401s. */
export function refreshAccessToken(): Promise<TokenPair> {
  if (!refreshing) {
    const pending = executeRefresh();
    refreshing = pending;
    void pending
      .catch(() => undefined)
      .finally(() => {
        if (refreshing === pending) refreshing = null;
      });
    return pending;
  }
  return refreshing;
}

export async function apiRequest<T>(path: string, options: RequestOptions = {}): Promise<T> {
  const result = await apiRequestDetailed<T>(path, options);
  return result.data;
}

export async function apiRequestDetailed<T>(
  path: string,
  options: RequestOptions = {},
): Promise<RawResponse<T>> {
  const method = options.method ?? "GET";
  const requestId = newRequestId();
  const headers = new Headers(options.headers);
  headers.set("accept", "application/json");
  headers.set("x-request-id", requestId);

  // Precedence: explicit token > device token for session routes > account token.
  const deviceToken = requiresDeviceToken(path) ? deviceTokenProvider?.() ?? null : null;
  const tokenUsed =
    options.token ??
    deviceToken ??
    (options.auth === false ? null : authBridge?.getAccessToken() ?? null);
  if (tokenUsed) {
    headers.set("authorization", `Bearer ${tokenUsed}`);
  }

  const controller = new AbortController();
  let timedOut = false;
  const timeoutMs = options.timeoutMs ?? config.defaultTimeoutMs;
  const timer = setTimeout(() => {
    timedOut = true;
    controller.abort();
  }, timeoutMs);
  const onExternalAbort = () => controller.abort();
  if (options.signal) {
    if (options.signal.aborted) controller.abort();
    else options.signal.addEventListener("abort", onExternalAbort, { once: true });
  }

  try {
    let response: Response;
    try {
      response = await fetch(`${config.baseUrl}${path}`, {
        method,
        headers,
        body: encodeBody(options.body, headers),
        signal: controller.signal,
        credentials: "same-origin",
      });
    } catch (err) {
      if (timedOut) {
        throw new ApiError({ kind: "timeout", requestId, path });
      }
      if (options.signal?.aborted) {
        throw new ApiError({ kind: "aborted", requestId, path });
      }
      throw toApiError(err);
    }

    const responseRequestId = response.headers.get("x-request-id") ?? requestId;

    if (
      response.status === 401 &&
      options.retryOn401 !== false &&
      !isAuthEndpoint(path) &&
      // Device tokens do not rotate through the refresh flow; retrying with an
      // account token would silently change the authenticated principal.
      !requiresDeviceToken(path)
    ) {
      // Another request may have rotated the token while this one was in
      // flight; retry with the fresh token instead of refreshing twice.
      const currentToken = authBridge?.getAccessToken() ?? null;
      if (tokenUsed && currentToken && currentToken !== tokenUsed) {
        return apiRequestDetailed<T>(path, { ...options, retryOn401: false });
      }
      try {
        await refreshAccessToken();
      } catch (refreshError) {
        authBridge?.clearSession();
        authBridge?.onUnauthorized?.();
        throw toApiError(refreshError);
      }
      return apiRequestDetailed<T>(path, { ...options, retryOn401: false });
    }

    const text = await response.text();

    if (!response.ok) {
      throw parseErrorBody(response.status, text, responseRequestId, path);
    }

    if (response.status === 204 || text.trim().length === 0) {
      return { data: undefined as T, status: response.status, requestId: responseRequestId };
    }

    try {
      return { data: JSON.parse(text) as T, status: response.status, requestId: responseRequestId };
    } catch {
      throw new ApiError({
        kind: "parse",
        status: response.status,
        requestId: responseRequestId,
        path,
      });
    }
  } finally {
    clearTimeout(timer);
    options.signal?.removeEventListener("abort", onExternalAbort);
  }
}

export const http = {
  get: <T>(path: string, options?: Omit<RequestOptions, "method" | "body">) =>
    apiRequest<T>(path, { ...options, method: "GET" }),
  post: <T>(path: string, body?: unknown, options?: Omit<RequestOptions, "method" | "body">) =>
    apiRequest<T>(path, { ...options, method: "POST", body }),
  patch: <T>(path: string, body?: unknown, options?: Omit<RequestOptions, "method" | "body">) =>
    apiRequest<T>(path, { ...options, method: "PATCH", body }),
  put: <T>(path: string, body?: unknown, options?: Omit<RequestOptions, "method" | "body">) =>
    apiRequest<T>(path, { ...options, method: "PUT", body }),
  del: <T>(path: string, options?: Omit<RequestOptions, "method" | "body">) =>
    apiRequest<T>(path, { ...options, method: "DELETE" }),
};
