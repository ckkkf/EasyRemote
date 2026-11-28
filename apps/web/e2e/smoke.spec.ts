import { expect, test } from "@playwright/test";

/**
 * Smoke test against the real Vite dev server with no control plane running.
 * It verifies that the login screen renders, that the offline state is
 * explained instead of crashing, and that no runtime JavaScript error occurs.
 *
 * Expected resource-load failures for /api/v1/* are collected separately: with
 * 127.0.0.1:8787 down the browser records them as failed resources, which is
 * exactly the outage this test asserts the UI survives.
 */
test("登录页渲染、服务离线优雅降级、控制台无运行时错误", async ({ page }) => {
  const consoleErrors: string[] = [];
  const pageErrors: string[] = [];
  page.on("console", (message) => {
    if (message.type() === "error") consoleErrors.push(message.text());
  });
  page.on("pageerror", (error) => {
    pageErrors.push(error.message);
  });

  await page.goto("/");
  await expect(page).toHaveURL(/\/login$/);

  await expect(page.getByRole("tab", { name: "登录" })).toBeVisible();
  await expect(page.getByRole("tab", { name: "注册" })).toBeVisible();
  await expect(page.getByLabel("邮箱", { exact: true })).toBeVisible();
  await expect(page.getByLabel("密码", { exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "登录" })).toBeVisible();
  await expect(page.getByRole("heading", { name: "欢迎回来" })).toBeVisible();

  await page.screenshot({ path: "test-results/login.png", fullPage: true });

  // Backend is not running: the shell must surface it explicitly.
  await expect(page.getByText(/控制面服务不可用|控制面服务降级/)).toBeVisible({ timeout: 12_000 });

  await page.getByRole("tab", { name: "注册" }).click();
  await expect(page.getByLabel("显示名称")).toBeVisible();
  await expect(page.getByLabel("确认密码")).toBeVisible();
  await page.screenshot({ path: "test-results/register.png", fullPage: true });

  // Protected routes must redirect, not crash.
  await page.goto("/devices/not-a-device");
  await expect(page).toHaveURL(/\/login$/);

  // No runtime exception may escape, regardless of backend availability.
  expect(pageErrors, pageErrors.join("\n")).toEqual([]);

  // Resource-load failures for /api/v1/* are the expected signal of the
  // control plane being down; everything else must be clean.
  const unexpected = consoleErrors.filter(
    (text) => !/Failed to load resource: the server responded with a status of 5\d\d/i.test(text),
  );
  expect(unexpected, unexpected.join("\n")).toEqual([]);
});
