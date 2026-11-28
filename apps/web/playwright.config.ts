import { defineConfig, devices } from "@playwright/test";

// Smoke tests run against the real Vite dev server. Chromium is taken from the
// system Chrome installation because no Playwright browser bundle is cached on
// this machine and the disk budget is tight.
export default defineConfig({
  testDir: "./e2e",
  // Starts one real er-server (temporary SQLite, random HTTP and relay ports)
  // for the browser integration test and stops it when the run ends.
  globalSetup: "./e2e/global-setup.ts",
  outputDir: "./test-results/artifacts",
  timeout: 30_000,
  expect: { timeout: 7_000 },
  fullyParallel: false,
  workers: 1,
  reporter: [["list"], ["json", { outputFile: "./test-results/report.json" }]],
  use: {
    baseURL: "http://127.0.0.1:5173",
    trace: "off",
    video: "off",
    screenshot: "only-on-failure",
    channel: "chrome",
  },
  projects: [{ name: "desktop-chrome", use: { ...devices["Desktop Chrome"], channel: "chrome" } }],
  webServer: {
    command: "npm run dev -- --host 127.0.0.1",
    url: "http://127.0.0.1:5173",
    reuseExistingServer: true,
    timeout: 60_000,
  },
});
