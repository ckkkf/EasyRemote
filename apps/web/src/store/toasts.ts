import { create } from "zustand";

export type ToastTone = "info" | "success" | "error";

export interface ToastItem {
  id: string;
  tone: ToastTone;
  title: string;
  description?: string;
  /** Milliseconds before auto-dismiss; 0 keeps the toast until dismissed. */
  ttl: number;
}

interface ToastState {
  items: ToastItem[];
  push: (toast: Omit<ToastItem, "id" | "ttl"> & { ttl?: number }) => string;
  dismiss: (id: string) => void;
  clear: () => void;
}

let counter = 0;
const timers = new Map<string, ReturnType<typeof setTimeout>>();

export const useToastStore = create<ToastState>((set, get) => ({
  items: [],
  push: (toast) => {
    counter += 1;
    const id = `toast_${counter}`;
    const item: ToastItem = {
      id,
      tone: toast.tone,
      title: toast.title,
      description: toast.description,
      ttl: toast.ttl ?? (toast.tone === "error" ? 8000 : 4200),
    };
    set({ items: [...get().items, item] });
    if (item.ttl > 0) {
      const timer = setTimeout(() => {
        timers.delete(id);
        get().dismiss(id);
      }, item.ttl);
      timers.set(id, timer);
    }
    return id;
  },
  dismiss: (id) => {
    const timer = timers.get(id);
    if (timer) {
      clearTimeout(timer);
      timers.delete(id);
    }
    set({ items: get().items.filter((item) => item.id !== id) });
  },
  clear: () => {
    for (const timer of timers.values()) clearTimeout(timer);
    timers.clear();
    set({ items: [] });
  },
}));

export function toastError(title: string, error?: { userMessage?: string; displayCode?: string }): void {
  useToastStore.getState().push({
    tone: "error",
    title,
    description: error
      ? `${error.userMessage ?? "未知错误"}${error.displayCode ? `（${error.displayCode}）` : ""}`
      : undefined,
  });
}
