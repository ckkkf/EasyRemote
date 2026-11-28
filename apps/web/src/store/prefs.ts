import { create } from "zustand";

export type ThemeName = "dark" | "light";
export type QualityPreset = "balanced" | "high" | "ultra";
export type EncoderPreference = "auto" | "hardware" | "software";

export interface Preferences {
  theme: ThemeName;
  quality: QualityPreset;
  fps: 30 | 60 | 120;
  bitrateKbps: number;
  encoder: EncoderPreference;
  language: "zh-CN";
  /** Default clipboard permission pre-selected for new control sessions. */
  clipboardDefault: boolean;
}

export interface QualityProfile {
  fps: 30 | 60 | 120;
  bitrateKbps: number;
}

export const QUALITY_PROFILES: Record<QualityPreset, QualityProfile> = {
  balanced: { fps: 30, bitrateKbps: 4000 },
  high: { fps: 60, bitrateKbps: 12000 },
  ultra: { fps: 120, bitrateKbps: 25000 },
};

export const DEFAULT_PREFERENCES: Preferences = {
  theme: "dark",
  quality: "high",
  fps: 60,
  bitrateKbps: 12000,
  encoder: "auto",
  language: "zh-CN",
  clipboardDefault: false,
};

const STORAGE_KEY = "easyremote.prefs.v1";
export const BITRATE_MIN = 500;
export const BITRATE_MAX = 50_000;

export function clampBitrate(value: number): number {
  if (!Number.isFinite(value)) return DEFAULT_PREFERENCES.bitrateKbps;
  return Math.min(BITRATE_MAX, Math.max(BITRATE_MIN, Math.round(value)));
}

/** Validate untrusted storage content before it reaches the UI. */
export function sanitizePreferences(raw: unknown): Preferences {
  const candidate = (raw ?? {}) as Partial<Preferences>;
  const theme = candidate.theme === "light" ? "light" : "dark";
  const quality =
    candidate.quality === "balanced" || candidate.quality === "ultra" ? candidate.quality : "high";
  const fps = candidate.fps === 30 || candidate.fps === 120 ? candidate.fps : 60;
  const encoder = candidate.encoder === "hardware" || candidate.encoder === "software" ? candidate.encoder : "auto";
  return {
    theme,
    quality,
    fps,
    bitrateKbps: clampBitrate(candidate.bitrateKbps ?? QUALITY_PROFILES[quality].bitrateKbps),
    encoder,
    language: "zh-CN",
    clipboardDefault: candidate.clipboardDefault === true,
  };
}

function load(): Preferences {
  if (typeof localStorage === "undefined") return { ...DEFAULT_PREFERENCES };
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return { ...DEFAULT_PREFERENCES };
    return sanitizePreferences(JSON.parse(raw));
  } catch {
    return { ...DEFAULT_PREFERENCES };
  }
}

function applyTheme(theme: ThemeName): void {
  if (typeof document === "undefined") return;
  document.documentElement.dataset.theme = theme;
  const meta = document.querySelector('meta[name="theme-color"]');
  if (meta) meta.setAttribute("content", theme === "dark" ? "#0b0e14" : "#f5f7fc");
}

interface PrefsState {
  prefs: Preferences;
  set: (patch: Partial<Preferences>) => void;
  setQuality: (quality: QualityPreset) => void;
  toggleTheme: () => void;
  reset: () => void;
}

export const usePrefsStore = create<PrefsState>((set, get) => ({
  prefs: load(),
  set: (patch) => {
    const next = sanitizePreferences({ ...get().prefs, ...patch });
    set({ prefs: next });
    applyTheme(next.theme);
    if (typeof localStorage !== "undefined") {
      try {
        localStorage.setItem(STORAGE_KEY, JSON.stringify(next));
      } catch {
        // Storage may be unavailable (private mode); preferences stay in memory.
      }
    }
  },
  setQuality: (quality) => {
    const profile = QUALITY_PROFILES[quality];
    get().set({ quality, fps: profile.fps, bitrateKbps: profile.bitrateKbps });
  },
  toggleTheme: () => {
    get().set({ theme: get().prefs.theme === "dark" ? "light" : "dark" });
  },
  reset: () => {
    set({ prefs: { ...DEFAULT_PREFERENCES } });
    applyTheme("dark");
    if (typeof localStorage !== "undefined") localStorage.removeItem(STORAGE_KEY);
  },
}));

/** Called once from main.tsx so the stored theme wins before first paint. */
export function initTheme(): void {
  applyTheme(usePrefsStore.getState().prefs.theme);
}
