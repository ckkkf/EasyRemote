import { describe, expect, it } from "vitest";
import {
  activeTransferCount,
  initialTransferState,
  nextQueued,
  overallProgress,
  transferReducer,
  type TransferAction,
  type TransferTask,
} from "../src/lib/transferQueue";

function task(id: string, overrides: Partial<TransferTask> = {}): TransferTask {
  return {
    id,
    sessionId: "ses_1",
    direction: "upload",
    name: `${id}.bin`,
    size: 1000,
    transferred: 0,
    status: "queued",
    error: null,
    createdAt: 1,
    startedAt: null,
    finishedAt: null,
    attempt: 1,
    ...overrides,
  };
}

const run = (actions: TransferAction[]) => actions.reduce(transferReducer, initialTransferState);

describe("transfer queue", () => {
  it("moves a task through queued -> running -> done", () => {
    const state = run([
      { type: "enqueue", task: task("a") },
      { type: "start", id: "a", at: 10 },
      { type: "progress", id: "a", transferred: 400 },
      { type: "succeed", id: "a", at: 20 },
    ]);
    const item = state.tasks[0]!;
    expect(item.status).toBe("done");
    expect(item.transferred).toBe(1000);
    expect(item.finishedAt).toBe(20);
    expect(activeTransferCount(state)).toBe(0);
  });

  it("clamps progress and ignores regressions", () => {
    const state = run([
      { type: "enqueue", task: task("a") },
      { type: "start", id: "a" },
      { type: "progress", id: "a", transferred: 800 },
      { type: "progress", id: "a", transferred: 500 },
      { type: "progress", id: "a", transferred: 5000 },
    ]);
    expect(state.tasks[0]?.transferred).toBe(1000);
  });

  it("records failure with reason and allows retry", () => {
    const failed = run([
      { type: "enqueue", task: task("a") },
      { type: "start", id: "a" },
      { type: "fail", id: "a", message: "服务端尚未实现该功能", code: "ER-9006" },
    ]);
    expect(failed.tasks[0]?.status).toBe("failed");
    expect(failed.tasks[0]?.error?.code).toBe("ER-9006");

    const retried = transferReducer(failed, { type: "retry", id: "a" });
    expect(retried.tasks[0]?.status).toBe("queued");
    expect(retried.tasks[0]?.attempt).toBe(2);
    expect(retried.tasks[0]?.transferred).toBe(0);
    expect(nextQueued(retried)?.id).toBe("a");
  });

  it("cancels running work and cannot revive completed work", () => {
    const cancelled = run([
      { type: "enqueue", task: task("a") },
      { type: "start", id: "a" },
      { type: "cancel", id: "a" },
    ]);
    expect(cancelled.tasks[0]?.status).toBe("cancelled");

    const done = run([
      { type: "enqueue", task: task("b") },
      { type: "start", id: "b" },
      { type: "succeed", id: "b" },
    ]);
    const afterCancel = transferReducer(done, { type: "cancel", id: "b" });
    expect(afterCancel.tasks[0]?.status).toBe("done");
    const afterRetry = transferReducer(done, { type: "retry", id: "b" });
    expect(afterRetry.tasks[0]?.status).toBe("done");
  });

  it("removes only finished tasks and clears finished entries", () => {
    const state = run([
      { type: "enqueue", task: task("a") },
      { type: "enqueue", task: task("b") },
      { type: "start", id: "a" },
      { type: "succeed", id: "a" },
    ]);
    const blocked = transferReducer(state, { type: "remove", id: "b" });
    expect(blocked.tasks).toHaveLength(2);
    const removed = transferReducer(state, { type: "remove", id: "a" });
    expect(removed.tasks).toHaveLength(1);
    const cleared = transferReducer(removed, { type: "clearFinished" });
    expect(cleared.tasks).toHaveLength(1);
  });

  it("computes overall progress with unknown sizes", () => {
    expect(overallProgress(task("a", { transferred: 250, status: "running" }))).toBe(0.25);
    expect(overallProgress(task("a", { size: null, transferred: 250 }))).toBeNull();
    expect(overallProgress(task("a", { status: "done", size: null }))).toBe(1);
    expect(overallProgress(task("a", { transferred: 9999, status: "running" }))).toBe(1);
  });
});
