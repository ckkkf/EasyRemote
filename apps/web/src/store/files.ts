// File-transfer queue backed by the real browser transports in api/transfer.ts.

import { create } from "zustand";
import { downloadTransfer, saveBlob, uploadTransfer } from "../api/transfer";
import { toApiError } from "../api/errors";
import {
  transferReducer,
  type TransferAction,
  type TransferTask,
} from "../lib/transferQueue";
import { useToastStore } from "./toasts";

interface FilesState {
  tasks: TransferTask[];
  enqueueUpload: (sessionId: string, file: File) => string;
  enqueueDownload: (sessionId: string, transferId: string, name: string) => string;
  cancel: (id: string) => void;
  retry: (id: string) => void;
  remove: (id: string) => void;
  clearFinished: () => void;
}

const uploadSources = new Map<string, File>();
const downloadSources = new Map<string, { sessionId: string; transferId: string; name: string }>();
const abortHandles = new Map<string, () => void>();
let running = false;
let sequence = 0;

function nextId(prefix: string): string {
  sequence += 1;
  return `${prefix}_${Date.now().toString(36)}_${sequence}`;
}

function dispatch(action: TransferAction): void {
  useFilesStore.setState((state) => ({
    tasks: transferReducer({ tasks: state.tasks }, action).tasks,
  }));
}

async function pump(): Promise<void> {
  if (running) return;
  const next = useFilesStore.getState().tasks.find((task) => task.status === "queued");
  if (!next) return;
  running = true;
  dispatch({ type: "start", id: next.id, at: Date.now() });

  try {
    if (next.direction === "upload") {
      const file = uploadSources.get(next.id);
      if (!file) throw new Error("源文件已不可用，请重新选择");
      const controller = new AbortController();
      abortHandles.set(next.id, () => controller.abort());
      const handle = uploadTransfer(
        next.sessionId,
        file,
        (loaded) => dispatch({ type: "progress", id: next.id, transferred: loaded }),
        controller.signal,
      );
      await handle.promise;
      dispatch({ type: "succeed", id: next.id, at: Date.now() });
      useToastStore.getState().push({ tone: "success", title: `已上传 ${next.name}` });
    } else {
      const source = downloadSources.get(next.id);
      if (!source) throw new Error("下载源信息缺失");
      const controller = new AbortController();
      abortHandles.set(next.id, () => controller.abort());
      let lastTotal: number | null = null;
      const blob = await downloadTransfer(
        source.sessionId,
        source.transferId,
        source.name,
        (loaded, total) => {
          lastTotal = total;
          dispatch({ type: "progress", id: next.id, transferred: loaded });
        },
        controller.signal,
      );
      if (lastTotal !== null && next.size === null) {
        useFilesStore.setState((state) => ({
          tasks: state.tasks.map((task) =>
            task.id === next.id ? { ...task, size: lastTotal as number } : task,
          ),
        }));
      }
      dispatch({ type: "succeed", id: next.id, at: Date.now() });
      saveBlob(blob, source.name);
      useToastStore.getState().push({ tone: "success", title: `已下载 ${source.name}` });
    }
  } catch (err) {
    const apiError = toApiError(err);
    if (apiError.kind === "aborted") {
      dispatch({ type: "cancel", id: next.id });
    } else {
      dispatch({
        type: "fail",
        id: next.id,
        message: apiError.userMessage,
        code: apiError.displayCode,
      });
      useToastStore.getState().push({
        tone: "error",
        title: `${next.name} 传输失败`,
        description: `${apiError.userMessage}（${apiError.displayCode}）`,
      });
    }
  } finally {
    abortHandles.delete(next.id);
    running = false;
    void pump();
  }
}

export const useFilesStore = create<FilesState>((_set, get) => ({
  tasks: [],

  enqueueUpload: (sessionId, file) => {
    const id = nextId("up");
    uploadSources.set(id, file);
    dispatch({
      type: "enqueue",
      task: {
        id,
        sessionId,
        direction: "upload",
        name: file.name,
        size: file.size,
        transferred: 0,
        status: "queued",
        error: null,
        createdAt: Date.now(),
        startedAt: null,
        finishedAt: null,
        attempt: 1,
      },
    });
    void pump();
    return id;
  },

  enqueueDownload: (sessionId, transferId, name) => {
    const id = nextId("down");
    downloadSources.set(id, { sessionId, transferId, name });
    dispatch({
      type: "enqueue",
      task: {
        id,
        sessionId,
        direction: "download",
        name,
        size: null,
        transferred: 0,
        status: "queued",
        error: null,
        createdAt: Date.now(),
        startedAt: null,
        finishedAt: null,
        attempt: 1,
      },
    });
    void pump();
    return id;
  },

  cancel: (id) => {
    abortHandles.get(id)?.();
    dispatch({ type: "cancel", id, at: Date.now() });
  },

  retry: (id) => {
    dispatch({ type: "retry", id });
    void pump();
  },

  remove: (id) => {
    uploadSources.delete(id);
    downloadSources.delete(id);
    dispatch({ type: "remove", id });
  },

  clearFinished: () => {
    for (const task of get().tasks) {
      if (task.status !== "queued" && task.status !== "running") {
        uploadSources.delete(task.id);
        downloadSources.delete(task.id);
      }
    }
    dispatch({ type: "clearFinished" });
  },
}));
