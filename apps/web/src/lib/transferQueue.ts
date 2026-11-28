// Pure queue model for file transfers. The UI store owns the real transport;
// this reducer only enforces queue invariants so they can be unit tested.

export type TransferDirection = "upload" | "download";
export type TransferStatus = "queued" | "running" | "done" | "failed" | "cancelled";

export interface TransferError {
  message: string;
  code?: string;
}

export interface TransferTask {
  id: string;
  sessionId: string;
  direction: TransferDirection;
  name: string;
  /** Byte size when known; null for streamed downloads without Content-Length. */
  size: number | null;
  transferred: number;
  status: TransferStatus;
  error: TransferError | null;
  createdAt: number;
  startedAt: number | null;
  finishedAt: number | null;
  attempt: number;
}

export interface TransferState {
  tasks: TransferTask[];
}

export type TransferAction =
  | { type: "enqueue"; task: TransferTask }
  | { type: "start"; id: string; at?: number }
  | { type: "progress"; id: string; transferred: number }
  | { type: "succeed"; id: string; at?: number }
  | { type: "fail"; id: string; message: string; code?: string; at?: number }
  | { type: "cancel"; id: string; at?: number }
  | { type: "retry"; id: string; at?: number }
  | { type: "remove"; id: string }
  | { type: "clearFinished" };

export const initialTransferState: TransferState = { tasks: [] };

const RUNNABLE: ReadonlySet<TransferStatus> = new Set(["queued", "running"]);
const RETRYABLE: ReadonlySet<TransferStatus> = new Set(["failed", "cancelled"]);
const FINISHED: ReadonlySet<TransferStatus> = new Set(["done", "failed", "cancelled"]);

function updateTask(
  state: TransferState,
  id: string,
  update: (task: TransferTask) => TransferTask | null,
): TransferState {
  let changed = false;
  const tasks = state.tasks.map((task) => {
    if (task.id !== id) return task;
    const next = update(task);
    if (!next) return task;
    changed = true;
    return next;
  });
  return changed ? { tasks } : state;
}

export function clampProgress(transferred: number, size: number | null): number {
  if (!Number.isFinite(transferred) || transferred < 0) return 0;
  if (size !== null && size >= 0) return Math.min(transferred, size);
  return transferred;
}

export function transferReducer(state: TransferState, action: TransferAction): TransferState {
  switch (action.type) {
    case "enqueue": {
      if (state.tasks.some((task) => task.id === action.task.id)) return state;
      return { tasks: [...state.tasks, action.task] };
    }
    case "start": {
      const at = action.at ?? Date.now();
      return updateTask(state, action.id, (task) =>
        task.status === "queued" ? { ...task, status: "running", startedAt: at } : null,
      );
    }
    case "progress": {
      return updateTask(state, action.id, (task) => {
        if (task.status !== "running" && task.status !== "queued") return null;
        const next = clampProgress(action.transferred, task.size);
        if (next <= task.transferred) return null;
        return { ...task, transferred: next, status: task.status === "queued" ? "running" : task.status };
      });
    }
    case "succeed": {
      const at = action.at ?? Date.now();
      return updateTask(state, action.id, (task) => {
        if (!RUNNABLE.has(task.status)) return null;
        return {
          ...task,
          status: "done",
          transferred: task.size ?? task.transferred,
          finishedAt: at,
          error: null,
        };
      });
    }
    case "fail": {
      const at = action.at ?? Date.now();
      return updateTask(state, action.id, (task) => {
        if (!RUNNABLE.has(task.status)) return null;
        return {
          ...task,
          status: "failed",
          finishedAt: at,
          error: { message: action.message, code: action.code },
        };
      });
    }
    case "cancel": {
      const at = action.at ?? Date.now();
      return updateTask(state, action.id, (task) => {
        if (!RUNNABLE.has(task.status)) return null;
        return {
          ...task,
          status: "cancelled",
          finishedAt: at,
          error: { message: "已取消", code: "CANCELLED" },
        };
      });
    }
    case "retry": {
      return updateTask(state, action.id, (task) => {
        if (!RETRYABLE.has(task.status)) return null;
        return {
          ...task,
          status: "queued",
          transferred: 0,
          error: null,
          startedAt: null,
          finishedAt: null,
          attempt: task.attempt + 1,
        };
      });
    }
    case "remove": {
      const target = state.tasks.find((task) => task.id === action.id);
      if (!target || !FINISHED.has(target.status)) return state;
      return { tasks: state.tasks.filter((task) => task.id !== action.id) };
    }
    case "clearFinished":
      return { tasks: state.tasks.filter((task) => !FINISHED.has(task.status)) };
    default:
      return state;
  }
}

export function activeTransferCount(state: TransferState): number {
  return state.tasks.filter((task) => RUNNABLE.has(task.status)).length;
}

export function overallProgress(task: TransferTask): number | null {
  if (task.status === "done") return 1;
  if (task.size === null || task.size <= 0) return null;
  return clampProgress(task.transferred / task.size, 1);
}

export function nextQueued(state: TransferState): TransferTask | null {
  return state.tasks.find((task) => task.status === "queued") ?? null;
}
