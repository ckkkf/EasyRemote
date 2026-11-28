import { create } from "zustand";
import { systemApi } from "../api/client";
import { ApiError, toApiError } from "../api/errors";
import type { HealthDto } from "../api/types";

export type HealthStatus = "unknown" | "checking" | "ok" | "degraded" | "unreachable";

interface HealthState {
  status: HealthStatus;
  health: HealthDto | null;
  error: ApiError | null;
  checkedAt: number | null;
  check: () => Promise<void>;
  startPolling: (intervalMs?: number) => () => void;
}

let pollTimer: ReturnType<typeof setInterval> | null = null;
let subscribers = 0;
let inFlight: Promise<void> | null = null;

export const useHealthStore = create<HealthState>((set, get) => ({
  status: "unknown",
  health: null,
  error: null,
  checkedAt: null,

  check: async () => {
    if (inFlight) return inFlight;
    set({ status: get().status === "unknown" ? "checking" : get().status });
    const run = (async () => {
      try {
        const health = await systemApi.health();
        set({ status: health.status === "ok" ? "ok" : "degraded", health, error: null, checkedAt: Date.now() });
      } catch (err) {
        const apiError = toApiError(err);
        // A 4xx means the service answered but the probe is wrong; 5xx (or a
        // proxy-generated 500) means the control plane is effectively down.
        const reachable = apiError.kind === "http" && (apiError.status ?? 0) < 500;
        set({
          status: reachable ? "degraded" : "unreachable",
          health: null,
          error: apiError,
          checkedAt: Date.now(),
        });
      } finally {
        inFlight = null;
      }
    })();
    inFlight = run;
    return run;
  },

  startPolling: (intervalMs = 10_000) => {
    subscribers += 1;
    void get().check();
    if (pollTimer === null) {
      pollTimer = setInterval(() => {
        void useHealthStore.getState().check();
      }, intervalMs);
    }
    return () => {
      subscribers = Math.max(0, subscribers - 1);
      if (subscribers === 0 && pollTimer !== null) {
        clearInterval(pollTimer);
        pollTimer = null;
      }
    };
  },
}));
