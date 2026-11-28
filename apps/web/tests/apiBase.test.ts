import { afterEach, describe, expect, it } from "vitest";
import { configureHttp, resetHttpForTests } from "../src/api/http";
import { defaultSignalUrl } from "../src/api/ws";
import { applyRuntimeApiBase, normalizeApiBase } from "../src/lib/apiBase";

afterEach(() => resetHttpForTests());

describe("defaultSignalUrl", () => {
  it("keeps the relative base phone-origin behaviour", () => {
    // No window in the node test environment: the relative base is the socket path.
    expect(defaultSignalUrl("/api/v1")).toBe("/api/v1/ws");
  });

  it("follows an absolute control-plane origin", () => {
    expect(defaultSignalUrl("http://127.0.0.1:39411/api/v1")).toBe(
      "ws://127.0.0.1:39411/api/v1/ws",
    );
    expect(defaultSignalUrl("https://cp.example/api/v1/")).toBe(
      "wss://cp.example/api/v1/ws",
    );
  });

  it("uses the configured base by default", () => {
    configureHttp({ baseUrl: "http://127.0.0.1:4123/api/v1" });
    expect(defaultSignalUrl()).toBe("ws://127.0.0.1:4123/api/v1/ws");
  });
});

describe("runtime API base override", () => {
  it("accepts relative and absolute bases", () => {
    expect(normalizeApiBase("/api/v1")).toBe("/api/v1");
    expect(normalizeApiBase("  http://127.0.0.1:9000/api/v1/  ")).toBe(
      "http://127.0.0.1:9000/api/v1",
    );
  });

  it("ignores unusable values", () => {
    expect(normalizeApiBase(undefined)).toBeNull();
    expect(normalizeApiBase(42)).toBeNull();
    expect(normalizeApiBase("   ")).toBeNull();
    expect(normalizeApiBase("ftp://example")).toBeNull();
    expect(applyRuntimeApiBase("not-a-base")).toBe(false);
    expect(defaultSignalUrl()).toBe("/api/v1/ws");
  });

  it("re-points every request and the socket", () => {
    expect(applyRuntimeApiBase("http://127.0.0.1:8081/api/v1")).toBe(true);
    expect(defaultSignalUrl()).toBe("ws://127.0.0.1:8081/api/v1/ws");
  });
});
