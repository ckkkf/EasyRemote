import { expect, test } from "@playwright/test";
import { readFile } from "node:fs/promises";

/**
 * Guards the production artefact: the built index.html must exist, reference a
 * hashed bundle and keep the Chinese language metadata. Runs against the dev
 * server shell only if a build has already been produced.
 */
test("构建产物可被服务器加载", async ({ page, request }) => {
  const html = await readFile("dist/index.html", "utf8");
  expect(html).toContain('lang="zh-CN"');
  expect(html).toMatch(/assets\/index-[A-Za-z0-9_-]+\.js/);

  const response = await request.get("/");
  expect(response.status()).toBe(200);
  const body = await response.text();
  expect(body).toContain('id="root"');

  await page.goto("/login");
  await expect(page.getByRole("tab", { name: "登录" })).toBeVisible();
});
