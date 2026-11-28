import { create } from "zustand";
import {
  defaultSignalUrl,
  SignalSocket,
  type LatencySample,
  type SignalStatus,
} from "../api/ws";
import { isTerminalSessionState } from "../api/types";
import type { SignalClientToServer, SignalServerToClient, SessionDto } from "../api/types";

export type WsStatus = SignalStatus | "unregistered";

interface WsState {
  status: WsStatus;
  detail: string | null;
  welcome: { serverTimeMs: number; heartbeatMs: number; protocolVersion: number } | null;
  latency: LatencySample[];
  loss: number | null;
  incoming: SessionDto[];
  lastEvent: SignalServerToClient | null;
  eventSeq: number;
  connectedDeviceId: string | null;
  connect: (deviceId: string, token: string) => void;
  disconnect: () => void;
  retry: () => void;
  send: (message: SignalClientToServer) => boolean;
  removeIncoming: (sessionId: string) => void;
  clearDetail: () => void;
}

const MAX_SAMPLES = 120;

let socket: SignalSocket | null = null;
let activeDeviceId: string | null = null;
let activeToken: string | null = null;
const listeners = new Set<(event: SignalServerToClient) => void>();

/** Subscribe to raw signalling events (used by the live session page). */
export function subscribeSignals(listener: (event: SignalServerToClient) => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function emit(event: SignalServerToClient): void {
  for (const listener of listeners) {
    try {
      listener(event);
    } catch {
      // A faulty subscriber must not break the signalling loop.
    }
  }
}

export const useWsStore = create<WsState>((set, get) => ({
  status: "unregistered",
  detail: null,
  welcome: null,
  latency: [],
  loss: null,
  incoming: [],
  lastEvent: null,
  eventSeq: 0,
  connectedDeviceId: null,

  connect: (deviceId, token) => {
    if (!deviceId || !token) {
      set({ status: "unregistered", detail: "尚未注册本浏览器设备" });
      return;
    }
    if (socket && activeDeviceId === deviceId && activeToken === token) {
      const status = socket.currentStatus;
      if (status === "open" || status === "handshaking" || status === "connecting") return;
    }
    activeDeviceId = deviceId;
    activeToken = token;
    socket?.close("替换连接");
    socket = new SignalSocket({
      url: defaultSignalUrl(),
      deviceId,
      deviceToken: token,
      protocolVersion: 1,
      reconnect: true,
      onStatus: (status, detail) => {
        set({ status, detail: detail ?? null, connectedDeviceId: deviceId });
        if (status === "closed") set({ welcome: null });
      },
      onEvent: (event) => {
        set((state) => {
          const next: Partial<WsState> = {
            lastEvent: event,
            eventSeq: state.eventSeq + 1,
          };
          if (event.type === "welcome") {
            next.welcome = {
              serverTimeMs: event.server_time_ms,
              heartbeatMs: event.heartbeat_ms,
              protocolVersion: event.protocol_version,
            };
          }
          if (event.type === "incoming_session") {
            const exists = state.incoming.some((item) => item.id === event.session.id);
            next.incoming = exists ? state.incoming : [...state.incoming, event.session];
          }
          if (event.type === "session_state" && isTerminalSessionState(event.state)) {
            next.incoming = state.incoming.filter((item) => item.id !== event.session_id);
          }
          return next as WsState;
        });
        emit(event);
      },
      onLatency: (sample) => {
        set((state) => ({
          latency: [...state.latency, sample].slice(-MAX_SAMPLES),
          loss: socket?.heartbeatLoss ?? null,
        }));
      },
      onProtocolError: () => {
        // Details are surfaced through onStatus; console noise is avoided so the
        // smoke test can assert a clean console.
      },
    });
    socket.connect();
  },

  disconnect: () => {
    socket?.close("用户断开");
    socket = null;
    activeDeviceId = null;
    activeToken = null;
    set({ status: "closed", welcome: null, connectedDeviceId: null });
  },

  retry: () => {
    const deviceId = activeDeviceId;
    const token = activeToken;
    socket?.close("重连");
    socket = null;
    if (deviceId && token) get().connect(deviceId, token);
  },

  send: (message) => socket?.send(message) ?? false,

  removeIncoming: (sessionId) => {
    set({ incoming: get().incoming.filter((item) => item.id !== sessionId) });
  },

  clearDetail: () => set({ detail: null }),
}));
