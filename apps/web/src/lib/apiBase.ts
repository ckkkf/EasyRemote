// Runtime API base override.
//
// The console is normally served from the same origin as the control plane
// (or behind the Vite dev proxy), so the base is the relative "/api/v1".
// A deployment that serves the bundle from a static host points the console at
// a real control-plane origin by defining `window.__ER_API_BASE__` before the
// app boots; the end-to-end suite uses the same hook to talk to a control
// plane on a random port.

import { configureHttp } from "../api/http";

/** Normalise a candidate base URL; null when it is unusable. */
export function normalizeApiBase(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim().replace(/\/+$/, "");
  if (trimmed.length === 0) return null;
  if (trimmed.startsWith("/")) return trimmed;
  if (/^https?:\/\//i.test(trimmed)) return trimmed;
  return null;
}

/** Apply an override if it is usable; returns whether the base changed. */
export function applyRuntimeApiBase(value: unknown): boolean {
  const base = normalizeApiBase(value);
  if (!base) return false;
  configureHttp({ baseUrl: base });
  return true;
}
