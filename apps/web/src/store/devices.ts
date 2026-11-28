import { create } from "zustand";
import { devicesApi } from "../api/client";
import { ApiError, toApiError } from "../api/errors";
import type { DeviceDto } from "../api/types";

export type LoadStatus = "idle" | "loading" | "ready" | "error";

interface DevicesState {
  status: LoadStatus;
  items: DeviceDto[];
  error: ApiError | null;
  loadedAt: number | null;
  load: (options?: { silent?: boolean }) => Promise<void>;
  upsert: (device: DeviceDto) => void;
  patchLocal: (id: string, patch: Partial<DeviceDto>) => void;
  remove: (id: string) => void;
}

export const useDevicesStore = create<DevicesState>((set, get) => ({
  status: "idle",
  items: [],
  error: null,
  loadedAt: null,

  load: async (options) => {
    if (!options?.silent) set({ status: get().status === "ready" ? "ready" : "loading", error: null });
    try {
      const devices = await devicesApi.list();
      set({ status: "ready", items: devices, error: null, loadedAt: Date.now() });
    } catch (err) {
      const apiError = toApiError(err);
      set({ status: "error", error: apiError });
      if (options?.silent) throw apiError;
    }
  },

  upsert: (device) => {
    const items = get().items;
    const index = items.findIndex((item) => item.id === device.id);
    if (index === -1) set({ items: [...items, device] });
    else {
      const copy = [...items];
      copy[index] = device;
      set({ items: copy });
    }
  },

  patchLocal: (id, patch) => {
    set({
      items: get().items.map((item) => (item.id === id ? { ...item, ...patch } : item)),
    });
  },

  remove: (id) => {
    set({ items: get().items.filter((item) => item.id !== id) });
  },
}));
