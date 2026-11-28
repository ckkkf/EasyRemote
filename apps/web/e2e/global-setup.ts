// Playwright global setup: start one real control plane for the whole run and
// hand its coordinates to the worker processes through the environment.

import { writeFileSync, mkdirSync } from "node:fs";
import { startControlPlane, type ControlPlane } from "./support/controlPlane";

export default async function globalSetup(): Promise<() => Promise<void>> {
  const controlPlane: ControlPlane = await startControlPlane();
  process.env.ER_E2E_API_BASE = controlPlane.apiBase;
  process.env.ER_E2E_API_ORIGIN = controlPlane.origin;
  process.env.ER_E2E_RELAY_ENDPOINT = controlPlane.relayEndpoint;
  process.env.ER_E2E_DB_PATH = controlPlane.databasePath;
  mkdirSync("test-results", { recursive: true });
  writeFileSync(
    "test-results/control-plane.json",
    JSON.stringify(
      {
        apiBase: controlPlane.apiBase,
        relayEndpoint: controlPlane.relayEndpoint,
        databasePath: controlPlane.databasePath,
        startedAt: new Date().toISOString(),
      },
      null,
      2,
    ),
  );
  return async () => {
    await controlPlane.stop();
  };
}
