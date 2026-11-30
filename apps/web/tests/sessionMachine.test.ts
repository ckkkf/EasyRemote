import { describe, expect, it } from "vitest";
import {
  computePathHint,
  networkRotateWarning,
  pathKindLabel,
  pathKindTone,
  initialSessionState,
  isTerminalPhase,
  pathHintLabel,
  phaseFromSessionState,
  sessionPhaseLabel,
  sessionReducer,
  type SessionEvent,
} from "../src/lib/sessionMachine";
import type { CandidateDto, SessionDto, SessionPermissions } from "../src/api/types";

const permissions: SessionPermissions = {
  video: true,
  audio: true,
  input: true,
  clipboard: false,
  files: true,
  files_write: false,
};

function sessionFixture(state: SessionDto["state"] = "pending"): SessionDto {
  return {
    id: "ses_00000000000000000000000000",
    host_device_id: "dev_host",
    controller_device_id: "dev_controller",
    controller_name: "MacBook",
    state,
    mode: "control",
    permissions,
    created_at: 1_700_000_000_000,
    expires_at: 1_700_000_600_000,
  };
}

const SESSION_ID = "ses_00000000000000000000000000";

const apply = (events: SessionEvent[]) =>
  events.reduce(sessionReducer, initialSessionState(1_700_000_000_000));

describe("session state machine", () => {
  it("walks the five phases in order", () => {
    const afterRequest = apply([{ type: "request", sessionId: "ses_1" }]);
    expect(afterRequest.phase).toBe("requesting");

    const pending = sessionReducer(afterRequest, { type: "created", session: sessionFixture("pending") });
    expect(pending.phase).toBe("awaiting_approval");

    const approved = sessionReducer(pending, {
      type: "state",
      state: "approved",
      sessionId: pending.sessionId ?? undefined,
    });
    expect(approved.phase).toBe("connecting");

    const active = sessionReducer(approved, {
      type: "state",
      state: "active",
      sessionId: approved.sessionId ?? undefined,
    });
    expect(active.phase).toBe("connected");
    expect(isTerminalPhase(active.phase)).toBe(false);

    const ended = sessionReducer(active, { type: "disconnect", reason: "主机结束" });
    expect(ended.phase).toBe("disconnected");
    expect(ended.endReason).toBe("主机结束");
    expect(isTerminalPhase(ended.phase)).toBe(true);
  });

  it("ignores backwards transitions while staying in a later phase", () => {
    const connected = apply([
      { type: "request", sessionId: SESSION_ID },
      { type: "created", session: sessionFixture("pending") },
      { type: "state", state: "approved", sessionId: SESSION_ID },
      { type: "state", state: "active", sessionId: SESSION_ID },
    ]);
    expect(connected.phase).toBe("connected");
    const stale = sessionReducer(connected, { type: "state", state: "pending", sessionId: SESSION_ID });
    expect(stale.phase).toBe("connected");
    expect(stale.revision).toBe(connected.revision);
  });

  it("keeps terminal phases sticky until reset", () => {
    const rejected = apply([
      { type: "request", sessionId: "ses_1" },
      { type: "state", state: "rejected", sessionId: "ses_1" },
    ]);
    expect(rejected.phase).toBe("rejected");
    const revived = sessionReducer(rejected, { type: "state", state: "active", sessionId: "ses_1" });
    expect(revived.phase).toBe("rejected");
    const reset = sessionReducer(revived, { type: "reset" });
    expect(reset.phase).toBe("idle");
  });

  it("keeps transitionedAt stable across repeated identical polls", () => {
    const connected = apply([
      { type: "request", sessionId: SESSION_ID },
      { type: "created", session: sessionFixture("pending") },
      { type: "state", state: "active", sessionId: SESSION_ID, at: 1000 },
    ]);
    const repeated = sessionReducer(connected, {
      type: "state",
      state: "active",
      sessionId: SESSION_ID,
      permissions,
      at: 5000,
    });
    expect(repeated).toBe(connected);
    expect(repeated.transitionedAt).toBe(1000);
  });

  it("ignores events for another session", () => {
    const state = apply([
      { type: "request", sessionId: "ses_A" },
      { type: "state", state: "approved", sessionId: "ses_A" },
    ]);
    const foreign = sessionReducer(state, { type: "state", state: "ended", sessionId: "ses_B" });
    expect(foreign.phase).toBe("connecting");
  });

  it("derives relay and direct path hints from candidates only", () => {
    const hostCandidate: CandidateDto = {
      kind: "host",
      address: "192.168.1.8:53412",
      priority: 100,
      protocol: "udp",
    };
    const relayCandidate: CandidateDto = {
      kind: "relay",
      address: "relay.example.com:3478",
      priority: 10,
      protocol: "udp",
    };
    expect(computePathHint([hostCandidate], null)).toBe("direct_candidates");
    expect(computePathHint([relayCandidate], null)).toBe("relay_only");
    expect(
      computePathHint([hostCandidate], {
        endpoint: "relay.example.com:3478",
        token: "t",
        tag: 1,
        expires_at: 1,
        max_kbps: 0,
      }),
    ).toBe("relay_standby");
    expect(pathHintLabel("relay_standby")).toContain("中继备用");
  });

  it("tracks peer candidates without duplicates", () => {
    const candidate: CandidateDto = {
      kind: "srflx",
      address: "203.0.113.5:4000",
      priority: 80,
      protocol: "udp",
    };
    const state = apply([
      { type: "request", sessionId: "ses_1" },
      { type: "peer_candidates", sessionId: "ses_1", candidates: [candidate] },
      { type: "peer_candidates", sessionId: "ses_1", candidates: [candidate] },
    ]);
    expect(state.peerCandidates).toHaveLength(1);
    expect(state.pathHint).toBe("direct_candidates");
  });

  it("marks failures with code and message", () => {
    const failed = apply([
      { type: "request", sessionId: "ses_1" },
      { type: "failure", message: "打洞失败", code: "ER-3003" },
    ]);
    expect(failed.phase).toBe("failed");
    expect(failed.failure?.code).toBe("ER-3003");
    expect(failed.failure?.message).toBe("打洞失败");
  });

  it("maps backend states to phases and labels", () => {
    expect(phaseFromSessionState("expired")).toBe("disconnected");
    expect(phaseFromSessionState("active")).toBe("connected");
    expect(phaseFromSessionState("rejected")).toBe("rejected");
    expect(sessionPhaseLabel("awaiting_approval")).toBe("等待对方批准");
    expect(sessionPhaseLabel("connected")).toBe("已连接");
  });
});

describe("服务端上报的连接路径", () => {
  it("p2p 显示直连、relay 显示中继", () => {
    expect(pathKindLabel("p2p")).toBe("直连");
    expect(pathKindLabel("relay")).toBe("中继");
  });

  it("还没上报时不显示，而不是猜一个", () => {
    expect(pathKindLabel(null)).toBeNull();
    expect(pathKindLabel(undefined)).toBeNull();
  });

  it("中继用警告色，直连用正常色", () => {
    // 中继能连上但体验差一截，徽标要让用户一眼看出来。
    expect(pathKindTone("relay")).toBe("warning");
    expect(pathKindTone("p2p")).toBe("success");
    expect(pathKindTone(null)).toBeNull();
  });
});

describe("网络密钥轮换的提示", () => {
  it("说清后果：所有设备要重新入网、会话会断", () => {
    const text = networkRotateWarning(3);
    expect(text).toContain("3 台设备");
    expect(text).toContain("会话会断开");
    expect(text).toContain("重新入网");
  });

  it("没有设备时也不说「0 台设备」", () => {
    expect(networkRotateWarning(0)).toContain("所有设备");
    expect(networkRotateWarning(0)).not.toContain("0 台");
  });
});
