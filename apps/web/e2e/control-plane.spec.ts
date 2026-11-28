import { expect, test } from "@playwright/test";
import { createHash, generateKeyPairSync } from "node:crypto";

/**
 * Browser end-to-end test against a real er-server.
 *
 * The control plane is started by e2e/global-setup.ts (temporary SQLite
 * database, random HTTP port, random relay port). Nothing here is mocked:
 * the console registers a real Ed25519 public key, the second device really is
 * a macOS device created through the REST API, the host really approves over
 * the control plane, and the diagnostics page really reads candidates and a
 * relay allocation from it.
 *
 * The console talks to that server through its runtime API base
 * (window.__ER_API_BASE__), which is also the only path a browser has for
 * pointing a bundle at a control plane on another origin.
 */

function required(name: string): string {
  const value = process.env[name];
  if (!value) {
    throw new Error(`${name} is missing; the Playwright global setup did not start a control plane`);
  }
  return value;
}

const HOST_CAPABILITIES = {
  platform: "macos",
  os_version: "15.2",
  arch: "aarch64",
  app_version: "0.1.0",
  can_host: true,
  can_control: true,
  capture_backends: ["avfoundation"],
  encoders: [
    {
      codec: "h264",
      hardware: true,
      backend: "videotoolbox",
      max_width: 3840,
      max_height: 2160,
      max_fps: 60,
    },
  ],
  decoders: ["h264"],
  audio_capture: false,
  audio_playback: true,
  clipboard_text: true,
  clipboard_image: false,
  file_transfer: true,
  gamepad: false,
  multiple_displays: true,
  hardware_cursor: true,
};

test("真实控制面联调：注册 → Web 设备 → 设备列表 → 会话 pending → 主机批准 → 诊断", async ({
  page,
  request,
}) => {
  test.setTimeout(150_000);
  const apiBase = required("ER_E2E_API_BASE");
  const relayEndpoint = required("ER_E2E_RELAY_ENDPOINT");
  const suffix = Date.now().toString(36);
  const email = `web-e2e-${suffix}@example.com`;
  const password = "E2ePassword123";
  const browserDeviceName = `E2E 浏览器控制台 ${suffix}`;
  const hostDeviceName = `E2E macOS 主机 ${suffix}`;

  const pageErrors: string[] = [];
  page.on("pageerror", (error) => pageErrors.push(error.message));

  // Point the console at the real control plane before any app code runs.
  await page.addInitScript((base: string) => {
    (window as unknown as Record<string, unknown>).__ER_API_BASE__ = base;
  }, apiBase);

  // --- 1. Register the account through the UI -----------------------------
  await page.goto("/login");
  await page.getByRole("tab", { name: "注册" }).click();
  await page.getByLabel("显示名称").fill("Web E2E 控制台");
  await page.getByLabel("邮箱", { exact: true }).fill(email);
  await page.getByLabel("密码", { exact: true }).fill(password);
  await page.getByLabel("确认密码").fill(password);
  const [registerResponse] = await Promise.all([
    page.waitForResponse(
      (response) =>
        response.url().endsWith("/api/v1/auth/register") &&
        response.request().method() === "POST",
    ),
    page.getByRole("button", { name: "创建账号并登录" }).click(),
  ]);
  expect(registerResponse.status()).toBe(201);
  const tokens = (await registerResponse.json()) as { access_token: string; user: { email: string } };
  expect(tokens.access_token.split(".")).toHaveLength(3);
  expect(tokens.user.email).toBe(email);
  await expect(page).toHaveURL(/\/$/);
  await expect(page.getByRole("heading", { name: "我的设备" })).toBeVisible();

  // --- 2. Register the console itself as a real Web device ----------------
  await page.goto("/account");
  await expect(page.getByRole("heading", { name: "本浏览器设备" })).toBeVisible();
  await expect(page.getByText("未注册", { exact: true })).toBeVisible();
  await page.getByLabel("设备名称").fill(browserDeviceName);
  const [deviceResponse] = await Promise.all([
    page.waitForResponse(
      (response) =>
        response.url().endsWith("/api/v1/devices") &&
        response.request().method() === "POST",
    ),
    page.getByRole("button", { name: "注册本浏览器" }).click(),
  ]);
  expect(deviceResponse.status()).toBe(201);
  const registered = (await deviceResponse.json()) as {
    device: { id: string; platform: string; fingerprint: string; name: string };
    device_token: string;
  };
  // The server only accepts a 32 byte Ed25519 key; a fingerprint means it
  // decoded the browser's standard base64 spelling of that key.
  expect(registered.device.platform).toBe("web");
  expect(registered.device.fingerprint).toMatch(/^[0-9a-f]{16}$/);
  expect(registered.device_token).toMatch(/^erd_/);
  const webDeviceId = registered.device.id;
  const webDeviceToken = registered.device_token;

  await expect(page.getByText("已注册", { exact: true })).toBeVisible();
  const deviceIdCell = page.locator(".kv", { hasText: "设备 ID" }).locator("dd");
  await expect(deviceIdCell).toHaveText(webDeviceId);
  const stored = await page.evaluate(() =>
    JSON.parse(localStorage.getItem("easyremote.webDevice.v1") ?? "null"),
  );
  expect(stored).toMatchObject({ deviceId: webDeviceId, deviceToken: webDeviceToken });

  // The signalling socket authenticates with the Hello device token because a
  // browser cannot add an Authorization header to a WebSocket upgrade.
  await expect(page.locator(".kv", { hasText: "信令状态" }).locator("dd")).toHaveText(
    "已连接",
    { timeout: 25_000 },
  );

  // --- 3. A second, real macOS device registered through the API ----------
  const login = await request.post(`${apiBase}/auth/login`, {
    data: { email, password },
  });
  expect(login.status()).toBe(200);
  const accessToken = ((await login.json()) as { access_token: string }).access_token;

  const { publicKey } = generateKeyPairSync("ed25519");
  const jwk = publicKey.export({ format: "jwk" }) as { x: string };
  const rawPublicKey = Buffer.from(jwk.x, "base64url");
  expect(rawPublicKey).toHaveLength(32);
  const standardBase64Key = rawPublicKey.toString("base64");
  const expectedFingerprint = createHash("sha256")
    .update(rawPublicKey)
    .digest("hex")
    .slice(0, 16);

  const hostRegister = await request.post(`${apiBase}/devices`, {
    headers: { authorization: `Bearer ${accessToken}` },
    data: {
      name: hostDeviceName,
      capabilities: HOST_CAPABILITIES,
      public_key: standardBase64Key,
      os_version: "15.2",
    },
  });
  expect(hostRegister.status()).toBe(201);
  const host = (await hostRegister.json()) as {
    device: { id: string; platform: string; fingerprint: string; trusted: boolean };
    device_token: string;
  };
  expect(host.device.platform).toBe("macos");
  // Same 32 bytes the test generated: the server decoded standard, padded base64.
  expect(host.device.fingerprint).toBe(expectedFingerprint);
  const hostDeviceId = host.device.id;
  const hostToken = host.device_token;

  // --- 4. The device list really contains both devices --------------------
  await page.goto("/");
  await expect(page.getByRole("link", { name: `查看设备 ${browserDeviceName}` })).toBeVisible();
  await expect(page.getByRole("link", { name: `查看设备 ${hostDeviceName}` })).toBeVisible();
  await page.screenshot({ path: "test-results/devices.png", fullPage: true });

  // --- 5. Create the session from the console -----------------------------
  await page.getByRole("button", { name: "快速连接" }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog).toBeVisible();
  const targetSelect = dialog.locator("select");
  await targetSelect.selectOption(hostDeviceId);
  await expect(targetSelect).toHaveValue(hostDeviceId);
  const [sessionResponse] = await Promise.all([
    page.waitForResponse(
      (response) =>
        /\/api\/v1\/sessions$/.test(response.url()) &&
        response.request().method() === "POST",
    ),
    dialog.getByRole("button", { name: "发送请求" }).click(),
  ]);
  expect(sessionResponse.status()).toBe(201);
  const session = (await sessionResponse.json()) as {
    id: string;
    state: string;
    host_device_id: string;
    controller_device_id: string;
    controller_name: string;
  };
  expect(session.state).toBe("pending");
  expect(session.host_device_id).toBe(hostDeviceId);
  expect(session.controller_device_id).toBe(webDeviceId);
  expect(session.controller_name).toBe(browserDeviceName);
  // Session routes are device scoped: the console must send its device token,
  // not the account access token.
  const sentAuth = sessionResponse.request().headers()["authorization"];
  expect(sentAuth).toBe(`Bearer ${webDeviceToken}`);

  await expect(page).toHaveURL(new RegExp(`/sessions/${session.id}$`));
  await expect(page.getByText("REST：等待批准", { exact: true })).toBeVisible();
  await expect(page.getByText("请求已送达主机，等待对方在 EasyRemote 主机应用中批准。")).toBeVisible();
  await page.screenshot({ path: "test-results/session-pending.png", fullPage: true });

  // Media numbers come from the peer channel, which a browser cannot join.
  await expect(
    page.locator(".metric", { hasText: "分辨率" }).locator(".metric__value"),
  ).toHaveText("—");

  const pendingRead = await request.get(`${apiBase}/sessions/${session.id}`, {
    headers: { authorization: `Bearer ${webDeviceToken}` },
  });
  expect(pendingRead.status()).toBe(200);
  expect(((await pendingRead.json()) as { state: string }).state).toBe("pending");

  // --- 6. The host approves over the control plane ------------------------
  const approve = await request.post(`${apiBase}/sessions/${session.id}/approve`, {
    headers: { authorization: `Bearer ${hostToken}` },
    data: {},
  });
  expect(approve.status()).toBe(200);
  const approved = (await approve.json()) as { state: string; ticket?: string | null };
  expect(approved.state).toBe("approved");
  expect(approved.ticket ?? "").not.toBe("");

  // The page learns about it through the REST poll or the WS session_state.
  await expect(page.getByText("REST：已批准", { exact: true })).toBeVisible({ timeout: 20_000 });
  await page.screenshot({ path: "test-results/session-approved.png", fullPage: true });

  // --- 7. Real candidates and a real relay allocation ---------------------
  const candidates = await request.post(`${apiBase}/sessions/${session.id}/candidates`, {
    headers: { authorization: `Bearer ${hostToken}` },
    data: {
      candidates: [
        {
          kind: "host",
          address: "192.168.1.77:53412",
          priority: 100,
          protocol: "udp",
        },
      ],
    },
  });
  expect(candidates.status()).toBe(202);

  const relay = await request.post(`${apiBase}/sessions/${session.id}/relay`, {
    headers: { authorization: `Bearer ${hostToken}` },
  });
  expect(relay.status()).toBe(200);
  const allocation = (await relay.json()) as { endpoint: string; tag: number; max_kbps: number };
  expect(allocation.endpoint).toBe(relayEndpoint);
  expect(allocation.tag).toBeGreaterThan(0);

  // --- 8. The diagnostics page shows that real data -----------------------
  await page.goto(`/diagnostics?session=${session.id}`);
  await expect(page.getByRole("heading", { name: "网络诊断", level: 1 })).toBeVisible();
  const table = page.getByRole("table", { name: "网络候选" });
  await expect(table).toBeVisible();
  await expect(table.getByRole("cell", { name: "192.168.1.77:53412" })).toBeVisible();
  await expect(page.getByText(/共 1 个候选/)).toBeVisible();
  await expect(page.getByText("未收到 srflx 候选。")).toBeVisible();
  await expect(page.locator(".kv", { hasText: "中继端点" }).locator("dd")).toHaveText(
    relayEndpoint,
  );
  await expect(page.locator(".kv", { hasText: "中继有效期" }).locator("dd")).not.toHaveText("—");
  await expect(page.locator(".kv", { hasText: "信令状态" }).locator("dd")).toHaveText("已连接", {
    timeout: 25_000,
  });
  const latestRtt = page.locator(".kv", { hasText: "最新 RTT" }).locator("dd");
  await expect(latestRtt).toHaveText(/\d+(\.\d+)? ms/, { timeout: 25_000 });
  await page.screenshot({ path: "test-results/diagnostics.png", fullPage: true });

  // Nothing may have thrown while all of this happened.
  expect(pageErrors, pageErrors.join("\n")).toEqual([]);
});
