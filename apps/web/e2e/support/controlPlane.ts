// Starts a real er-server for the browser end-to-end suite.
//
// The control plane runs from a temporary SQLite database on a random HTTP
// port with a random UDP relay port, so the suite never touches data/ and
// never collides with a developer's own server on 8787.

import { spawn, type ChildProcess } from "node:child_process";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export interface ControlPlane {
  /** e.g. http://127.0.0.1:39411 */
  origin: string;
  /** e.g. http://127.0.0.1:39411/api/v1 */
  apiBase: string;
  /** Advertised relay endpoint, e.g. 127.0.0.1:52001 */
  relayEndpoint: string;
  databasePath: string;
  stop: () => Promise<void>;
}

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "../../../..");
export const SERVER_BINARY = resolve(REPO_ROOT, "target/debug/er-server");

function freePort(): Promise<number> {
  return new Promise((resolvePort, reject) => {
    const probe = createServer();
    probe.once("error", reject);
    probe.listen(0, "127.0.0.1", () => {
      const address = probe.address();
      const port = typeof address === "object" && address ? address.port : 0;
      probe.close(() => (port > 0 ? resolvePort(port) : reject(new Error("no free port"))));
    });
  });
}

async function waitForHealth(origin: string, child: ChildProcess, logs: string[]): Promise<void> {
  const deadline = Date.now() + 20_000;
  for (;;) {
    if (child.exitCode !== null) {
      throw new Error(`er-server exited with ${child.exitCode}\n${logs.join("\n")}`);
    }
    try {
      const response = await fetch(`${origin}/api/v1/healthz`);
      if (response.ok) {
        const body = (await response.json()) as { status?: string; database?: string };
        if (body.status === "ok" && body.database === "ok") return;
      }
    } catch {
      // not listening yet
    }
    if (Date.now() > deadline) {
      throw new Error(`er-server did not become healthy\n${logs.join("\n")}`);
    }
    await new Promise((r) => setTimeout(r, 100));
  }
}

export async function startControlPlane(): Promise<ControlPlane> {
  if (!existsSync(SERVER_BINARY)) {
    throw new Error(
      `missing ${SERVER_BINARY}; run \`cargo build -p er-server\` before the browser suite`,
    );
  }
  const httpPort = await freePort();
  const relayPort = await freePort();
  const dir = mkdtempSync(join(tmpdir(), "er-web-e2e-"));
  const databasePath = join(dir, "easyremote.db");
  const configPath = join(dir, "server.json");
  const relayEndpoint = `127.0.0.1:${relayPort}`;
  writeFileSync(
    configPath,
    JSON.stringify(
      {
        bind: `127.0.0.1:${httpPort}`,
        db_path: databasePath,
        jwt_secret: `e2e-jwt-secret-${httpPort}-0123456789`,
        ticket_secret: `e2e-ticket-secret-${httpPort}-0123456789`,
        relay_bind: `127.0.0.1:${relayPort}`,
        relay_endpoint: relayEndpoint,
        relay_enabled: true,
        require_approval: true,
        heartbeat_ms: 1000,
        cors_origins: ["http://127.0.0.1:5173"],
        log_level: "warn",
      },
      null,
      2,
    ),
  );

  const logs: string[] = [];
  const child = spawn(SERVER_BINARY, ["--config", configPath], {
    stdio: ["ignore", "pipe", "pipe"],
    env: { ...process.env, ER_SERVER_LOG_LEVEL: "warn" },
  });
  const collect = (chunk: Buffer) => {
    for (const line of chunk.toString().split("\n")) {
      if (line.trim()) logs.push(line.trim());
    }
    while (logs.length > 60) logs.shift();
  };
  child.stdout?.on("data", collect);
  child.stderr?.on("data", collect);

  const origin = `http://127.0.0.1:${httpPort}`;
  await waitForHealth(origin, child, logs);

  const stop = async () => {
    if (child.exitCode === null) {
      child.kill("SIGTERM");
      await new Promise<void>((r) => {
        const timer = setTimeout(() => {
          child.kill("SIGKILL");
          r();
        }, 3_000);
        child.once("exit", () => {
          clearTimeout(timer);
          r();
        });
      });
    }
    rmSync(dir, { recursive: true, force: true });
  };

  return {
    origin,
    apiBase: `${origin}/api/v1`,
    relayEndpoint,
    databasePath,
    stop,
  };
}
