// End-to-end: a real browser decodes live frames from a real host.
//
// This is the only test that proves the WebSocket media fallback works: the
// control plane, the host daemon and the WebCodecs path are all real. It needs
// a running control plane with a registered host, so it is skipped unless
// ER_E2E_SERVER and ER_E2E_HOST are set:
//
//   ER_E2E_SERVER=http://127.0.0.1:8788 ER_E2E_HOST=win-acc2 npx playwright test remote-media
//
// Chrome (not bundled Chromium) is required because the open-source Chromium
// build ships without H.264.

import { expect, test } from "@playwright/test";

const server = process.env.ER_E2E_SERVER ?? "";
const hostName = process.env.ER_E2E_HOST ?? "";
// Devices belong to an account, so the test has to use the account that owns
// the host. Without credentials it registers a throw-away user (useful only
// when the host happens to belong to that fresh account, i.e. never in
// practice), which is why the documented invocation passes them.
const email = process.env.ER_E2E_EMAIL ?? "";
const password = process.env.ER_E2E_PASSWORD ?? "Sup3rSecret!";
const skip = !server || !hostName || !email;

test.describe("remote media", () => {
  test.skip(skip, "set ER_E2E_SERVER, ER_E2E_HOST and ER_E2E_EMAIL to run against a live host");
  // A real host has to capture, encode and push frames through the bridge.
  test.setTimeout(120_000);

  test("browser decodes live frames from the host", async ({ page, request }) => {
    const registered = await request.post(`${server}/api/v1/auth/login`, {
      data: { email, password },
    });
    expect(registered.ok(), await registered.text()).toBeTruthy();
    const tokens = (await registered.json()) as {
      access_token: string;
      refresh_token: string;
      user: { id: string; email: string; display_name: string; created_at: number };
    };

    // A browser controller registers itself as a Web device: session routes are
    // device-scoped, and the media bridge authenticates with this token.
    const publicKey = Buffer.alloc(32, 1).toString("base64url");
    const deviceResponse = await request.post(`${server}/api/v1/devices`, {
      headers: { authorization: `Bearer ${tokens.access_token}` },
      data: {
        name: "e2e-browser",
        public_key: publicKey,
        capabilities: {
          platform: "web",
          os_version: "e2e",
          arch: "wasm32",
          app_version: "0.1.0",
          can_host: false,
          can_control: true,
          capture_backends: [],
          encoders: [],
          decoders: ["h264"],
          audio_capture: false,
          audio_playback: true,
          clipboard_text: true,
          clipboard_image: false,
          file_transfer: true,
          gamepad: false,
          multiple_displays: false,
          hardware_cursor: false,
        },
      },
    });
    expect(deviceResponse.ok(), await deviceResponse.text()).toBeTruthy();
    const device = (await deviceResponse.json()) as {
      device: { id: string; name: string; fingerprint: string };
      device_token: string;
    };

    const list = await request.get(`${server}/api/v1/devices`, {
      headers: { authorization: `Bearer ${tokens.access_token}` },
    });
    const devices = (await list.json()) as Array<{ id: string; name: string }>;
    const host = devices.find((item) => item.name === hostName);
    expect(host, `host ${hostName} must be registered`).toBeTruthy();

    const created = await request.post(`${server}/api/v1/sessions`, {
      headers: { authorization: `Bearer ${device.device_token}` },
      data: { target_device_id: host!.id, mode: "control" },
    });
    expect(created.ok(), await created.text()).toBeTruthy();
    const session = (await created.json()) as { id: string; state: string };

    // Open the page first: it polls the session state and joins the bridge the
    // moment the host approves. Waiting for approval here instead would burn the
    // host's join window and the test would race the daemon.

    // Seed the console's storage so the page opens directly on the session.
    await page.addInitScript(
      ([auth, webDevice]) => {
        sessionStorage.setItem("easyremote.auth.v1", JSON.stringify(auth));
        localStorage.setItem("easyremote.webDevice.v1", JSON.stringify(webDevice));
      },
      [
        {
          accessToken: tokens.access_token,
          refreshToken: tokens.refresh_token,
          user: tokens.user,
          expiresAt: Date.now() + 900_000,
        },
        {
          deviceId: device.device.id,
          deviceToken: device.device_token,
          name: device.device.name,
          fingerprint: device.device.fingerprint,
          registeredAt: Date.now(),
        },
      ] as const,
    );

    const consoleErrors: string[] = [];
    page.on("console", (message) => {
      if (message.type() === "error") consoleErrors.push(message.text());
    });

    await page.goto(`${server}/sessions/${session.id}`);

    // Wait for real decoded pictures, not for a spinner to disappear.
    await page.waitForFunction(
      () => {
        const stats = (window as unknown as { __erMediaStats?: { framesDecoded: number } })
          .__erMediaStats;
        return !!stats && stats.framesDecoded > 0;
      },
      undefined,
      { timeout: 45_000 },
    );

    const stats = await page.evaluate(
      () => (window as unknown as { __erMediaStats: Record<string, unknown> }).__erMediaStats,
    );
    console.log("media stats:", JSON.stringify(stats));
    expect(Number(stats.framesDecoded)).toBeGreaterThan(0);
    expect(Number(stats.width)).toBeGreaterThan(0);
    expect(Number(stats.height)).toBeGreaterThan(0);
    expect(stats.status).toBe("streaming");

    await page.screenshot({ path: "test-results/remote-media.png", fullPage: false });

    // Input: click and type into the canvas, then read the bridge counters. The
    // bridge counts PeerMessage::Input frames it forwarded, so this proves the
    // browser actually sent them (injection on the host is reported separately
    // in the host's session report).
    const canvas = page.locator("canvas.remote__canvas");
    await canvas.click({ position: { x: 40, y: 40 } });
    await canvas.press("KeyA");
    await page.waitForTimeout(500);

    await expect
      .poll(
        async () => {
          const response = await request.get(
            `${server}/api/v1/sessions/${session.id}/media/stats`,
            { headers: { authorization: `Bearer ${device.device_token}` } },
          );
          if (!response.ok()) return -1;
          const body = (await response.json()) as { stats?: { input_events?: number } };
          return body.stats?.input_events ?? 0;
        },
        { timeout: 15_000, intervals: [500] },
      )
      .toBeGreaterThan(0);

    expect(consoleErrors, consoleErrors.join("\n")).toEqual([]);
  });
});
