// Real loopback HTTP integration tests for the API client: refresh-and-retry,
// error parsing, timeout and transport failures all go through global fetch.

import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";
import {
  apiRequest,
  apiRequestDetailed,
  configureHttp,
  resetHttpForTests,
  setAuthBridge,
} from "../src/api/http";
import { ApiError } from "../src/api/errors";
import type { TokenPair, UserDto } from "../src/api/types";

const user: UserDto = {
  id: "usr_00000000000000000000000000",
  email: "ops@example.com",
  display_name: "Ops",
  created_at: 1_700_000_000_000,
};

interface ServerState {
  accessToken: string;
  refreshToken: string;
  refreshCount: number;
  rejectRefresh: boolean;
  lastRequestId: string | null;
}

let server: Server;
let baseUrl = "";
const state: ServerState = {
  accessToken: "access-1",
  refreshToken: "refresh-1",
  refreshCount: 0,
  rejectRefresh: false,
  lastRequestId: null,
};

const bridge = {
  accessToken: "stale-access" as string | null,
  refreshToken: "refresh-1" as string | null,
  cleared: false,
  unauthorized: 0,
  getAccessToken: () => bridge.accessToken,
  getRefreshToken: () => bridge.refreshToken,
  applyTokenPair: (pair: TokenPair) => {
    bridge.accessToken = pair.access_token;
    bridge.refreshToken = pair.refresh_token;
  },
  clearSession: () => {
    bridge.accessToken = null;
    bridge.refreshToken = null;
    bridge.cleared = true;
  },
  onUnauthorized: () => {
    bridge.unauthorized += 1;
  },
};

function json(res: ServerResponse, status: number, body: unknown): void {
  const payload = JSON.stringify(body);
  res.writeHead(status, { "content-type": "application/json", "x-request-id": "srv-req-echo" });
  res.end(payload);
}

async function readBody(req: IncomingMessage): Promise<string> {
  const chunks: Buffer[] = [];
  for await (const chunk of req) chunks.push(Buffer.from(chunk));
  return Buffer.concat(chunks).toString("utf8");
}

beforeAll(async () => {
  server = createServer((req, res) => {
    void (async () => {
      const url = new URL(req.url ?? "/", "http://127.0.0.1");
      state.lastRequestId = (req.headers["x-request-id"] as string | undefined) ?? null;
      const authorization = req.headers.authorization ?? "";

      if (url.pathname === "/api/v1/auth/refresh" && req.method === "POST") {
        state.refreshCount += 1;
        const body = JSON.parse(await readBody(req)) as { refresh_token?: string };
        if (state.rejectRefresh || body.refresh_token !== state.refreshToken) {
          json(res, 401, { code: "AUTH_TOKEN_INVALID", message: "refresh rejected" });
          return;
        }
        const pair: TokenPair = {
          access_token: "access-2",
          refresh_token: "refresh-2",
          expires_in: 900,
          refresh_expires_in: 86_400,
          user,
        };
        state.accessToken = pair.access_token;
        state.refreshToken = pair.refresh_token;
        json(res, 200, pair);
        return;
      }

      if (url.pathname === "/api/v1/auth/login" && req.method === "POST") {
        json(res, 401, { code: "AUTH_INVALID_CREDENTIALS", message: "bad credentials" });
        return;
      }

      if (url.pathname === "/api/v1/protected") {
        if (authorization !== `Bearer ${state.accessToken}`) {
          json(res, 401, { code: "AUTH_TOKEN_EXPIRED", message: "access token expired" });
          return;
        }
        json(res, 200, { ok: true, access: state.accessToken });
        return;
      }

      if (url.pathname === "/api/v1/conflict") {
        res.writeHead(409, { "content-type": "application/json", "x-request-id": "hdr-req-9" });
        res.end(
          JSON.stringify({
            code: "DEVICE_OFFLINE",
            message: "target device is offline",
            detail: "last_seen=1700000000000",
            request_id: "body-req-9",
          }),
        );
        return;
      }

      if (url.pathname === "/api/v1/not-json") {
        res.writeHead(200, { "content-type": "text/html" });
        res.end("<html>proxy error</html>");
        return;
      }

      if (url.pathname === "/api/v1/slow") {
        setTimeout(() => {
          if (!res.writableEnded) json(res, 200, { ok: true });
        }, 250);
        return;
      }

      if (url.pathname === "/api/v1/no-content" && req.method === "DELETE") {
        res.writeHead(204);
        res.end();
        return;
      }

      json(res, 404, { code: "SESSION_NOT_FOUND", message: "no route" });
    })();
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address() as AddressInfo;
  baseUrl = `http://127.0.0.1:${address.port}/api/v1`;
});

afterAll(async () => {
  server.closeAllConnections();
  await new Promise<void>((resolve) => server.close(() => resolve()));
});

beforeEach(() => {
  resetHttpForTests();
  configureHttp({ baseUrl, defaultTimeoutMs: 2000 });
  state.accessToken = "access-1";
  state.refreshToken = "refresh-1";
  state.refreshCount = 0;
  state.rejectRefresh = false;
  bridge.accessToken = "stale-access";
  bridge.refreshToken = "refresh-1";
  bridge.cleared = false;
  bridge.unauthorized = 0;
  setAuthBridge(bridge);
});

describe("http client against a real server", () => {
  it("parses JSON and echoes the request id", async () => {
    bridge.accessToken = "access-1";
    const result = await apiRequestDetailed<{ ok: boolean }>("/protected");
    expect(result.data.ok).toBe(true);
    expect(result.requestId).toBe("srv-req-echo");
    expect(state.lastRequestId).toMatch(/^req_/);
  });

  it("refreshes once on 401 and retries with the new token", async () => {
    const data = await apiRequest<{ ok: boolean; access: string }>("/protected");
    expect(data.ok).toBe(true);
    expect(data.access).toBe("access-2");
    expect(state.refreshCount).toBe(1);
    expect(bridge.accessToken).toBe("access-2");
    expect(bridge.refreshToken).toBe("refresh-2");
  });

  it("coalesces concurrent 401 refreshes into a single refresh call", async () => {
    const [first, second] = await Promise.all([
      apiRequest<{ ok: boolean }>("/protected"),
      apiRequest<{ ok: boolean }>("/protected"),
    ]);
    expect(first.ok).toBe(true);
    expect(second.ok).toBe(true);
    expect(state.refreshCount).toBe(1);
  });

  it("surfaces the ER code, Chinese message and body request id", async () => {
    await expect(apiRequest("/conflict")).rejects.toMatchObject({
      kind: "http",
      status: 409,
      erCode: "ER-2002",
      requestId: "body-req-9",
    });
    try {
      await apiRequest("/conflict");
      throw new Error("expected failure");
    } catch (err) {
      expect(err).toBeInstanceOf(ApiError);
      const apiError = err as ApiError;
      expect(apiError.userMessage).toBe("目标设备当前离线");
      expect(apiError.retryable).toBe(false);
    }
  });

  it("does not refresh credentials for auth endpoints", async () => {
    await expect(
      apiRequest("/auth/login", { method: "POST", body: { email: "a@b.c", password: "x" } }),
    ).rejects.toMatchObject({ status: 401, erCode: "ER-1001" });
    expect(state.refreshCount).toBe(0);
  });

  it("clears the session when refresh itself is rejected", async () => {
    state.rejectRefresh = true;
    await expect(apiRequest("/protected")).rejects.toBeInstanceOf(ApiError);
    expect(bridge.cleared).toBe(true);
    expect(bridge.unauthorized).toBe(1);
    expect(bridge.accessToken).toBeNull();
  });

  it("treats a slow response as a timeout", async () => {
    await expect(apiRequest("/slow", { timeoutMs: 40 })).rejects.toMatchObject({ kind: "timeout" });
  });

  it("reports parse failures separately from HTTP failures", async () => {
    await expect(apiRequest("/not-json")).rejects.toMatchObject({ kind: "parse", status: 200 });
  });

  it("returns undefined for 204 responses", async () => {
    bridge.accessToken = "access-1";
    await expect(apiRequest("/no-content", { method: "DELETE" })).resolves.toBeUndefined();
  });

  it("classifies an unreachable port as a network error", async () => {
    const probe = createServer();
    await new Promise<void>((resolve) => probe.listen(0, "127.0.0.1", resolve));
    const port = (probe.address() as AddressInfo).port;
    await new Promise<void>((resolve) => probe.close(() => resolve()));
    configureHttp({ baseUrl: `http://127.0.0.1:${port}/api/v1` });
    await expect(apiRequest("/protected")).rejects.toMatchObject({ kind: "network" });
  });
});
