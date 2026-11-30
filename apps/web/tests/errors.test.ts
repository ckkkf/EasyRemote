import { describe, expect, it } from "vitest";
import {
  ApiError,
  ERROR_CODES,
  blockHint,
  lookupByEr,
  lookupByToken,
  parseErrorBody,
  toApiError,
} from "../src/api/errors";

describe("ER-code registry", () => {
  it("contains the complete registry range", () => {
    expect(ERROR_CODES.length).toBeGreaterThanOrEqual(69);
    const numbers = new Set(ERROR_CODES.map((entry) => entry.number));
    expect(numbers.size).toBe(ERROR_CODES.length);
    expect(lookupByToken("DEVICE_OFFLINE")?.er).toBe("ER-2002");
    expect(lookupByEr("ER-1001")?.token).toBe("AUTH_INVALID_CREDENTIALS");
    expect(lookupByToken("AUTH_RATE_LIMITED")?.retryable).toBe(true);
    expect(lookupByToken("AUTH_INVALID_CREDENTIALS")?.retryable).toBe(false);
  });

  it("keeps Chinese messages for auth, session and file codes", () => {
    expect(lookupByToken("AUTH_INVALID_CREDENTIALS")?.zh).toContain("邮箱或密码");
    expect(lookupByToken("SESSION_REJECTED_BY_HOST")?.zh).toContain("拒绝");
    expect(lookupByToken("FILE_HASH_MISMATCH")?.zh).toContain("哈希");
    expect(blockHint(6001)).toContain("文件");
    expect(blockHint(9999)).toContain("服务器");
  });

  it("parses an ErrorBody with code, request id and detail", () => {
    const error = parseErrorBody(
      409,
      JSON.stringify({
        code: "DEVICE_OFFLINE",
        message: "target device is offline",
        detail: "last_seen=...",
        request_id: "req_abc",
      }),
    );
    expect(error.kind).toBe("http");
    expect(error.status).toBe(409);
    expect(error.erCode).toBe("ER-2002");
    expect(error.userMessage).toBe("目标设备当前离线");
    expect(error.requestId).toBe("req_abc");
    expect(error.retryable).toBe(false);
  });

  it("accepts ER-coded bodies and keeps unknown codes visible", () => {
    const erBody = parseErrorBody(400, JSON.stringify({ code: "ER-4008", message: "version" }));
    expect(erBody.token).toBe("SESSION_VERSION_MISMATCH");
    expect(erBody.displayCode).toBe("ER-4008");

    const unknown = parseErrorBody(502, "<html>bad gateway</html>");
    expect(unknown.erCode).toBe("HTTP-502");
    expect(unknown.displayCode).toBe("HTTP-502");
    expect(unknown.userMessage).toContain("502");
  });

  it("normalises non-HTTP failures", () => {
    const abort = toApiError(new DOMException("aborted", "AbortError"));
    expect(abort.kind).toBe("aborted");
    expect(abort.userMessage).toBe("请求已取消");

    const network = new ApiError({ kind: "network" });
    expect(network.retryable).toBe(true);
    expect(network.userMessage).toContain("8787");

    const timeout = new ApiError({ kind: "timeout", requestId: "req_1" });
    expect(timeout.displayCode).toBe("LOCAL");
    expect(timeout.toJSON().kind).toBe("timeout");
  });

  it("把服务端的 retry_after 读出来，并只在限流时改文案", () => {
    const limited = new ApiError({
      kind: "http",
      status: 429,
      token: "AUTH_RATE_LIMITED",
      detail: "retry_after=42",
    });
    expect(limited.retryAfterSeconds).toBe(42);
    expect(limited.userMessage).toBe("操作太频繁，请 42 秒后再试");

    // 别的可重试码也带 retry_after（服务端 2026-11-30 起对所有可重试码都发），
    // 但文案不该被改写——「设备离线，请 1 秒后再试」很怪。
    const offline = new ApiError({
      kind: "http",
      status: 409,
      token: "DEVICE_OFFLINE",
      detail: "retry_after=1",
    });
    expect(offline.retryAfterSeconds).toBe(1);
    expect(offline.userMessage).toBe("目标设备当前离线");

    // 没有 detail 时是 null，不瞎猜。
    const plain = new ApiError({ kind: "http", status: 500, token: "INTERNAL_ERROR" });
    expect(plain.retryAfterSeconds).toBeNull();
  });
});
