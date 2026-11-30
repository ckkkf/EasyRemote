// UI state machine for one remote session.
//
// The control plane reports SessionState transitions over REST and the
// signalling socket; this reducer folds both sources into the five phases the
// operator sees: 请求中 → 等待对方批准 → 建立中 → 已连接 → 断开.

import type {
  CandidateDto,
  RelayAllocation,
  SessionDto,
  SessionPermissions,
  SessionState,
} from "../api/types";
import { describePermissions, permissionsEqual } from "./permissions";

export type SessionPhase =
  | "idle"
  | "requesting"
  | "awaiting_approval"
  | "connecting"
  | "connected"
  | "disconnected"
  | "rejected"
  | "failed";

export type PathHint =
  | "unknown"
  | "direct_candidates"
  | "relay_assigned"
  | "relay_only"
  | "relay_standby";

export interface SessionFailure {
  message: string;
  code?: string;
}

export interface SessionMachineState {
  phase: SessionPhase;
  sessionId: string | null;
  permissions: SessionPermissions | null;
  relay: RelayAllocation | null;
  pathHint: PathHint;
  ownCandidates: CandidateDto[];
  peerCandidates: CandidateDto[];
  failure: SessionFailure | null;
  endReason: string | null;
  transitionedAt: number;
  revision: number;
}

export type SessionEvent =
  | { type: "request"; sessionId?: string; at?: number }
  | { type: "created"; session: SessionDto; at?: number }
  | {
      type: "state";
      state: SessionState;
      sessionId?: string;
      permissions?: SessionPermissions;
      relay?: RelayAllocation | null;
      at?: number;
    }
  | { type: "relay"; sessionId?: string; relay: RelayAllocation; at?: number }
  | { type: "own_candidates"; sessionId?: string; candidates: CandidateDto[]; at?: number }
  | { type: "peer_candidates"; sessionId?: string; candidates: CandidateDto[]; at?: number }
  | { type: "failure"; message: string; code?: string; at?: number }
  | { type: "disconnect"; reason?: string; at?: number }
  | { type: "reset" };

export const TERMINAL_PHASES: ReadonlySet<SessionPhase> = new Set([
  "disconnected",
  "rejected",
  "failed",
]);

export function initialSessionState(now = Date.now()): SessionMachineState {
  return {
    phase: "idle",
    sessionId: null,
    permissions: null,
    relay: null,
    pathHint: "unknown",
    ownCandidates: [],
    peerCandidates: [],
    failure: null,
    endReason: null,
    transitionedAt: now,
    revision: 0,
  };
}

const FORWARD_RANK: Record<SessionPhase, number> = {
  idle: 0,
  requesting: 1,
  awaiting_approval: 2,
  connecting: 3,
  connected: 4,
  disconnected: 5,
  rejected: 5,
  failed: 5,
};

export function isTerminalPhase(phase: SessionPhase): boolean {
  return TERMINAL_PHASES.has(phase);
}

export function phaseFromSessionState(state: SessionState): SessionPhase {
  switch (state) {
    case "pending":
      return "awaiting_approval";
    case "approved":
      return "connecting";
    case "active":
      return "connected";
    case "rejected":
      return "rejected";
    case "expired":
    case "ended":
      return "disconnected";
    default:
      return "idle";
  }
}

export function sessionPhaseLabel(phase: SessionPhase): string {
  switch (phase) {
    case "idle":
      return "未开始";
    case "requesting":
      return "请求中";
    case "awaiting_approval":
      return "等待对方批准";
    case "connecting":
      return "建立中";
    case "connected":
      return "已连接";
    case "disconnected":
      return "已断开";
    case "rejected":
      return "已被拒绝";
    case "failed":
      return "连接失败";
  }
}

export function pathHintLabel(hint: PathHint): string {
  switch (hint) {
    case "direct_candidates":
      return "直连候选已交换";
    case "relay_assigned":
      return "中继已分配";
    case "relay_only":
      return "仅中继候选";
    case "relay_standby":
      return "直连候选可用 · 中继备用";
    case "unknown":
      return "未知";
  }
}

/** True when the event belongs to a different session than the one tracked. */
function isForeignEvent(state: SessionMachineState, sessionId?: string): boolean {
  if (!sessionId || !state.sessionId) return false;
  return sessionId !== state.sessionId;
}

function withTransition(
  state: SessionMachineState,
  patch: Partial<SessionMachineState>,
  at: number,
): SessionMachineState {
  return {
    ...state,
    ...patch,
    transitionedAt: at,
    revision: state.revision + 1,
  };
}

function mergeCandidates(current: CandidateDto[], incoming: CandidateDto[]): CandidateDto[] {
  const seen = new Set(current.map((c) => `${c.kind}|${c.address}|${c.protocol}`));
  const merged = [...current];
  for (const candidate of incoming) {
    const key = `${candidate.kind}|${candidate.address}|${candidate.protocol}`;
    if (seen.has(key)) continue;
    seen.add(key);
    merged.push(candidate);
  }
  return merged;
}

/** Derive the path hint from observed candidates and relay allocation only. */
export function computePathHint(
  peerCandidates: CandidateDto[],
  relay: RelayAllocation | null,
): PathHint {
  const peerHasDirect = peerCandidates.some((c) => c.kind === "host" || c.kind === "srflx");
  const peerHasRelay = peerCandidates.some((c) => c.kind === "relay");
  if (relay && peerHasDirect) return "relay_standby";
  if (relay) return "relay_assigned";
  if (peerHasDirect) return "direct_candidates";
  if (peerHasRelay) return "relay_only";
  return "unknown";
}

export function sessionReducer(
  state: SessionMachineState,
  event: SessionEvent,
): SessionMachineState {
  if (event.type === "reset") return initialSessionState();

  const at = event.at ?? Date.now();

  if (event.type === "request") {
    if (isTerminalPhase(state.phase) || state.phase === "idle") {
      return withTransition(
        state,
        {
          phase: "requesting",
          sessionId: event.sessionId ?? null,
          failure: null,
          endReason: null,
          permissions: null,
          relay: null,
          pathHint: "unknown",
          ownCandidates: [],
          peerCandidates: [],
        },
        at,
      );
    }
    return state;
  }

  if (event.type === "created") {
    if (isTerminalPhase(state.phase)) return state;
    if (state.phase !== "idle" && state.phase !== "requesting") return state;
    const phase = phaseFromSessionState(event.session.state);
    return withTransition(
      state,
      {
        phase,
        sessionId: event.session.id,
        permissions: event.session.permissions,
        relay: event.session.relay ?? null,
        failure: null,
        endReason: phase === "disconnected" ? "会话已结束" : null,
      },
      at,
    );
  }

  if (event.type === "state") {
    if (isForeignEvent(state, event.sessionId)) return state;
    if (isTerminalPhase(state.phase)) return state;
    const target = phaseFromSessionState(event.state);
    if (target === "idle") return state;
    const backward =
      target !== "disconnected" &&
      target !== "rejected" &&
      target !== "failed" &&
      FORWARD_RANK[target] < FORWARD_RANK[state.phase];
    if (backward) return state;

    // Idempotent updates keep transitionedAt stable, which is what the live
    // session timer reads; repeated REST polls must not reset it to zero.
    const permissionsSame =
      event.permissions === undefined ||
      (state.permissions !== null && permissionsEqual(state.permissions, event.permissions));
    if (target === state.phase && permissionsSame) return state;

    const relay = event.relay !== undefined ? event.relay : state.relay;
    const pathHint = computePathHint(state.peerCandidates, relay);
    return withTransition(
      state,
      {
        phase: target,
        sessionId: event.sessionId ?? state.sessionId,
        permissions: event.permissions ?? state.permissions,
        relay,
        pathHint,
        endReason: target === "disconnected" ? state.endReason ?? "会话已结束" : null,
        failure: null,
      },
      at,
    );
  }

  if (event.type === "relay") {
    if (isForeignEvent(state, event.sessionId)) return state;
    if (isTerminalPhase(state.phase)) return state;
    return withTransition(
      state,
      {
        relay: event.relay,
        sessionId: event.sessionId ?? state.sessionId,
        pathHint: computePathHint(state.peerCandidates, event.relay),
      },
      at,
    );
  }

  if (event.type === "own_candidates" || event.type === "peer_candidates") {
    if (isForeignEvent(state, event.sessionId)) return state;
    const key = event.type === "own_candidates" ? "ownCandidates" : "peerCandidates";
    const merged = mergeCandidates(state[key], event.candidates);
    const peerCandidates = key === "peerCandidates" ? merged : state.peerCandidates;
    return withTransition(
      state,
      {
        [key]: merged,
        pathHint: computePathHint(peerCandidates, state.relay),
      },
      at,
    );
  }

  if (event.type === "failure") {
    if (isTerminalPhase(state.phase)) return state;
    return withTransition(
      state,
      {
        phase: "failed",
        failure: { message: event.message, code: event.code },
      },
      at,
    );
  }

  if (event.type === "disconnect") {
    if (isTerminalPhase(state.phase)) return state;
    return withTransition(
      state,
      {
        phase: "disconnected",
        endReason: event.reason ?? "会话已结束",
      },
      at,
    );
  }

  return state;
}

/** Seconds the session has been live, from the first connected transition. */
export function connectedDuration(state: SessionMachineState, now = Date.now()): number | null {
  if (state.phase !== "connected") return null;
  return Math.max(0, now - state.transitionedAt);
}

export function permissionsSummary(permissions: SessionPermissions | null): string {
  return permissions ? describePermissions(permissions).join(" · ") || "无权限" : "—";
}

/**
 * 服务端上报的连接路径 → 徽标文案。
 *
 * 与 `pathHintLabel` 的区别：那个是**交换候选时猜的**（还没有真正的连接），
 * 这个是**两端激活后确认的**。所以这里只认 `p2p` / `relay`，
 * 其他一律返回 null——不知道就说不知道，别显示一个猜的。
 */
export function pathKindLabel(
  kind: "p2p" | "relay" | null | undefined,
): string | null {
  switch (kind) {
    case "p2p":
      return "直连";
    case "relay":
      return "中继";
    default:
      return null;
  }
}

/** 连接路径 → 徽标色调：中继要显眼（体验明显更差），直连用正常色。 */
export function pathKindTone(
  kind: "p2p" | "relay" | null | undefined,
): "success" | "warning" | null {
  switch (kind) {
    case "p2p":
      return "success";
    case "relay":
      return "warning";
    default:
      return null;
  }
}

/**
 * 轮换网络密钥前的提示文案。
 *
 * 轮换会让**该账号下所有设备**的入网密钥立刻失效、正在跑的会话断开，
 * 所以这句话必须把后果说清楚——它出现在确认对话框里，用户点之前唯一的信息来源。
 */
export function networkRotateWarning(deviceCount: number): string {
  const scope =
    deviceCount > 0 ? `该账号下的 ${deviceCount} 台设备` : "该账号下的所有设备";
  return `轮换后${scope}会立刻失去入网密钥，正在进行的会话会断开；每台设备需要重新入网。确定继续？`;
}
