import { create } from "zustand";
import { ApiError, toApiError } from "../api/errors";
import { authApi } from "../api/client";
import { setAuthBridge } from "../api/http";
import type { TokenPair, UserDto } from "../api/types";

const STORAGE_KEY = "easyremote.auth.v1";

interface PersistedAuth {
  accessToken: string;
  refreshToken: string;
  user: UserDto;
  expiresAt: number;
}

export type AuthStatus = "booting" | "anonymous" | "authenticated";

interface AuthState {
  status: AuthStatus;
  user: UserDto | null;
  accessToken: string | null;
  refreshToken: string | null;
  expiresAt: number | null;
  /** Session was restored from storage but /me could not confirm it yet. */
  unverified: boolean;
  error: ApiError | null;
  pending: boolean;
  init: () => Promise<void>;
  login: (email: string, password: string, captcha?: { id: string; code: string }) => Promise<void>;
  register: (
    email: string,
    password: string,
    displayName: string,
    captcha?: { id: string; code: string },
  ) => Promise<void>;
  logout: () => Promise<void>;
  applyTokenPair: (pair: TokenPair) => void;
  clearSession: () => void;
  setUser: (user: UserDto) => void;
  refreshProfile: () => Promise<void>;
}

function readPersisted(): PersistedAuth | null {
  if (typeof sessionStorage === "undefined") return null;
  try {
    const raw = sessionStorage.getItem(STORAGE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as PersistedAuth;
    if (!parsed.accessToken || !parsed.refreshToken || !parsed.user) return null;
    return parsed;
  } catch {
    return null;
  }
}

function persist(state: Pick<AuthState, "accessToken" | "refreshToken" | "user" | "expiresAt">): void {
  if (typeof sessionStorage === "undefined") return;
  if (!state.accessToken || !state.refreshToken || !state.user) {
    sessionStorage.removeItem(STORAGE_KEY);
    return;
  }
  const payload: PersistedAuth = {
    accessToken: state.accessToken,
    refreshToken: state.refreshToken,
    user: state.user,
    expiresAt: state.expiresAt ?? 0,
  };
  sessionStorage.setItem(STORAGE_KEY, JSON.stringify(payload));
}

export const useAuthStore = create<AuthState>((set, get) => ({
  status: "booting",
  user: null,
  accessToken: null,
  refreshToken: null,
  expiresAt: null,
  unverified: false,
  error: null,
  pending: false,

  init: async () => {
    const persisted = readPersisted();
    if (!persisted) {
      set({ status: "anonymous" });
      return;
    }
    set({
      status: "authenticated",
      user: persisted.user,
      accessToken: persisted.accessToken,
      refreshToken: persisted.refreshToken,
      expiresAt: persisted.expiresAt,
      unverified: true,
    });
    try {
      const me = await authApi.me();
      set({ user: me, unverified: false });
      persist({ ...get(), user: me });
    } catch (err) {
      const apiError = toApiError(err);
      if (apiError.status === 401) {
        get().clearSession();
      } else {
        // Backend unreachable: keep the cached session and let the UI show the
        // offline banner instead of logging the operator out.
        set({ unverified: true, error: apiError });
      }
    }
  },

  login: async (email, password, captcha) => {
    set({ pending: true, error: null });
    try {
      const pair = await authApi.login({
        identifier: email,
        password,
        captcha_id: captcha?.id,
        captcha_code: captcha?.code,
        device_hint: "web-console",
      });
      get().applyTokenPair(pair);
      set({ status: "authenticated", pending: false, unverified: false });
    } catch (err) {
      const apiError = toApiError(err);
      set({ pending: false, error: apiError });
      throw apiError;
    }
  },

  register: async (email, password, displayName, captcha) => {
    set({ pending: true, error: null });
    try {
      const pair = await authApi.register({
        email,
        password,
        display_name: displayName,
        captcha_id: captcha?.id,
        captcha_code: captcha?.code,
      });
      get().applyTokenPair(pair);
      set({ status: "authenticated", pending: false, unverified: false });
    } catch (err) {
      const apiError = toApiError(err);
      set({ pending: false, error: apiError });
      throw apiError;
    }
  },

  logout: async () => {
    const refreshToken = get().refreshToken;
    try {
      if (refreshToken) await authApi.logout(refreshToken);
    } catch {
      // Local sign-out must succeed even when the server is unreachable.
    }
    get().clearSession();
  },

  applyTokenPair: (pair) => {
    const next = {
      accessToken: pair.access_token,
      refreshToken: pair.refresh_token,
      user: pair.user,
      expiresAt: Date.now() + pair.expires_in * 1000,
      status: "authenticated" as const,
      unverified: false,
      error: null,
    };
    set(next);
    persist({ ...get(), ...next });
  },

  clearSession: () => {
    set({
      status: "anonymous",
      user: null,
      accessToken: null,
      refreshToken: null,
      expiresAt: null,
      unverified: false,
    });
    persist({ accessToken: null, refreshToken: null, user: null, expiresAt: null });
  },

  setUser: (user) => {
    set({ user });
    persist({ ...get(), user });
  },

  refreshProfile: async () => {
    const me = await authApi.me();
    set({ user: me });
    persist({ ...get(), user: me });
  },
}));

// Wire the HTTP layer to this store exactly once.
setAuthBridge({
  getAccessToken: () => useAuthStore.getState().accessToken,
  getRefreshToken: () => useAuthStore.getState().refreshToken,
  applyTokenPair: (pair) => useAuthStore.getState().applyTokenPair(pair),
  clearSession: () => useAuthStore.getState().clearSession(),
  onUnauthorized: () => {
    useAuthStore.getState().clearSession();
  },
});
