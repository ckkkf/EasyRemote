// 运营后台客户端集成测试（P10-T3/T10）：真实 loopback HTTP。

import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { adminApi, configureAdmin, resetAdminForTests, setAdminToken } from "../src/api/admin";
import { ApiError } from "../src/api/errors";

let server: Server;
let base = "";
const seen: { method: string; url: string; auth: string | null; body: string }[] = [];

beforeAll(async () => {
  server = createServer((req, res) => {
    let body = "";
    req.on("data", (chunk) => (body += chunk));
    req.on("end", () => {
      seen.push({
        method: req.method ?? "GET",
        url: req.url ?? "",
        auth: (req.headers.authorization as string | undefined) ?? null,
        body,
      });
      res.setHeader("content-type", "application/json");
      if (req.url === "/admin/session") {
        res.end(JSON.stringify({ token: "ad1.test", expires_in: 1800 }));
        return;
      }
      if (req.url?.startsWith("/admin/sessions")) {
        res.end(JSON.stringify({ items: [{ id: "ses_1", state: "active" }], has_more: false }));
        return;
      }
      if (req.url?.startsWith("/admin/audit")) {
        res.end(JSON.stringify({ items: [{ id: "1", action: "admin.ban", at: 1 }], has_more: false }));
        return;
      }
      if (req.method === "POST") {
        res.statusCode = 204;
        res.end();
        return;
      }
      res.statusCode = 404;
      res.end(JSON.stringify({ code: "ER-2001", message: "nope" }));
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  base = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
});

afterAll(() => {
  server.close();
});

beforeEach(() => {
  seen.length = 0;
  resetAdminForTests();
  configureAdmin(base);
});

describe("运营后台客户端", () => {
  it("封禁必须二次确认，且走 ban/unban 两个动作路径", async () => {
    await expect(
      adminApi.setUserStatus("usr_1", "ban", { confirmed: false }),
    ).rejects.toThrow();
    expect(seen.some((r) => r.url === "/admin/users/usr_1/ban")).toBe(false);

    await adminApi.setUserStatus("usr_1", "ban", { confirmed: true });
    expect(seen.find((r) => r.url === "/admin/users/usr_1/ban")?.method).toBe("POST");

    await adminApi.setUserStatus("usr_1", "unban", { confirmed: true });
    expect(seen.find((r) => r.url === "/admin/users/usr_1/unban")?.method).toBe("POST");
  });

  it("版本策略与运行期开关都走二次确认，body 与服务器契约一致", async () => {
    // 未确认：两个写操作都不该发请求。
    await expect(
      adminApi.publishVersion(
        { platform: "macos", min_supported_version: "1.0.0", latest_version: "1.2.0", rollout_percent: 25 },
        { confirmed: false },
      ),
    ).rejects.toThrow();
    await expect(
      adminApi.setSwitch("unattended_allowed", false, { confirmed: false }),
    ).rejects.toThrow();
    expect(seen.some((r) => r.url === "/admin/version")).toBe(false);
    expect(seen.some((r) => r.url === "/admin/switches")).toBe(false);

    // 确认后：字段名必须与服务端一致（写错就是静默 400）。
    await adminApi.publishVersion(
      { platform: "macos", min_supported_version: "1.0.0", latest_version: "1.2.0", rollout_percent: 25 },
      { confirmed: true },
    );
    expect(JSON.parse(seen.find((r) => r.url === "/admin/version")!.body)).toEqual({
      platform: "macos",
      min_supported_version: "1.0.0",
      latest_version: "1.2.0",
      rollout_percent: 25,
    });

    await adminApi.setSwitch("unattended_allowed", false, { confirmed: true });
    expect(JSON.parse(seen.find((r) => r.url === "/admin/switches")!.body)).toEqual({
      name: "unattended_allowed",
      enabled: false,
    });
  });

  it("发布产物必须二次确认，且 body 与服务器契约一致", async () => {
    // 没确认：客户端直接抛错，**不发请求**（「默认只读」就是这么实现的）。
    await expect(
      adminApi.publishRelease(
        {
          platform: "macos",
          version: "1.2.3",
          url: "https://example.com/app.dmg",
          sha256: "a".repeat(64),
          signature: "sig",
        },
        { confirmed: false },
      ),
    ).rejects.toThrow();
    expect(seen.some((r) => r.url === "/admin/releases")).toBe(false);

    // 确认后：发一次 POST，字段一个不少。
    await adminApi.publishRelease(
      {
        platform: "macos",
        version: "1.2.3",
        url: "https://example.com/app.dmg",
        sha256: "a".repeat(64),
        signature: "sig",
        notes_url: "https://example.com/notes",
      },
      { confirmed: true },
    );
    const request = seen.find((r) => r.url === "/admin/releases");
    expect(request?.method).toBe("POST");
    expect(JSON.parse(request!.body)).toEqual({
      platform: "macos",
      version: "1.2.3",
      url: "https://example.com/app.dmg",
      sha256: "a".repeat(64),
      signature: "sig",
      notes_url: "https://example.com/notes",
    });
  });

  it("用引导令牌换令牌并保存", async () => {
    const session = await adminApi.login("bootstrap", "ops-1");
    expect(session.token).toBe("ad1.test");
    expect(seen[0]?.url).toBe("/admin/session");
    expect(JSON.parse(seen[0]!.body)).toEqual({ bootstrap_token: "bootstrap", operator: "ops-1" });
  });

  it("读接口带上 admin 令牌", async () => {
    setAdminToken("ad1.test");
    const page = await adminApi.sessions();
    expect(page.items.length).toBe(1);
    expect(seen[0]?.auth).toBe("Bearer ad1.test");
  });

  it("写操作没有二次确认时客户端直接拒绝，且不发请求", async () => {
    setAdminToken("ad1.test");
    await expect(
      adminApi.setUserStatus("usr_1", "ban", { confirmed: false }),
    ).rejects.toBeInstanceOf(ApiError);
    expect(seen.length).toBe(0);
  });

  it("确认后的写操作会真的发出去", async () => {
    setAdminToken("ad1.test");
    await adminApi.setUserStatus("usr_1", "ban", { confirmed: true });
    expect(seen[0]?.method).toBe("POST");
    expect(seen[0]?.url).toBe("/admin/users/usr_1/ban");
    expect(seen[0]?.auth).toBe("Bearer ad1.test");
  });

  it("发布版本与开关也要确认", async () => {
    setAdminToken("ad1.test");
    await expect(
      adminApi.publishVersion(
        { platform: "macos", min_supported_version: "1.0.0", latest_version: "1.2.0", rollout_percent: 10 },
        { confirmed: false },
      ),
    ).rejects.toBeInstanceOf(ApiError);
    await adminApi.setSwitch("unattended_allowed", false, { confirmed: true });
    expect(seen[0]?.url).toBe("/admin/switches");
  });
});
