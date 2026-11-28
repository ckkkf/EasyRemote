// File-transfer transport for one session.
//
// TODO(api): crates/er-proto/src/api.rs defines no file endpoints. The console
// targets the proposed session-scoped routes below; when er-server answers 404
// or ER-9006 the queue surfaces the failure verbatim instead of pretending the
// transfer ran. Payloads never leave the browser unless these requests succeed.

import { ApiError, parseErrorBody } from "./errors";
import { apiBaseUrl, currentAccessToken } from "./http";

function requestId(): string {
  const cryptoObj = globalThis.crypto;
  if (cryptoObj && typeof cryptoObj.randomUUID === "function") {
    return `req_${cryptoObj.randomUUID()}`;
  }
  return `req_${Date.now().toString(36)}`;
}

function uploadPath(sessionId: string): string {
  return `/sessions/${encodeURIComponent(sessionId)}/files`;
}

function downloadPath(sessionId: string, transferId: string): string {
  return `/sessions/${encodeURIComponent(sessionId)}/files/${encodeURIComponent(transferId)}`;
}

export interface TransferHandle {
  promise: Promise<void>;
  abort: () => void;
}

/** Upload with real XHR upload-progress events. */
export function uploadTransfer(
  sessionId: string,
  file: File,
  onProgress: (loaded: number, total: number) => void,
  signal?: AbortSignal,
): TransferHandle {
  const xhr = new XMLHttpRequest();
  const url = `${apiBaseUrl()}${uploadPath(sessionId)}`;
  const promise = new Promise<void>((resolve, reject) => {
    if (signal?.aborted) {
      reject(new ApiError({ kind: "aborted" }));
      return;
    }
    const form = new FormData();
    form.append("file", file, file.name);
    xhr.open("POST", url, true);
    const token = currentAccessToken();
    if (token) xhr.setRequestHeader("authorization", `Bearer ${token}`);
    xhr.setRequestHeader("x-request-id", requestId());

    const onAbort = () => xhr.abort();
    signal?.addEventListener("abort", onAbort, { once: true });

    xhr.upload.addEventListener("progress", (event) => {
      if (event.lengthComputable) onProgress(event.loaded, event.total);
    });
    xhr.addEventListener("load", () => {
      signal?.removeEventListener("abort", onAbort);
      if (xhr.status >= 200 && xhr.status < 300) {
        onProgress(file.size, file.size);
        resolve();
        return;
      }
      reject(parseErrorBody(xhr.status, xhr.responseText ?? "", xhr.getResponseHeader("x-request-id")));
    });
    xhr.addEventListener("error", () => {
      signal?.removeEventListener("abort", onAbort);
      reject(new ApiError({ kind: "network" }));
    });
    xhr.addEventListener("abort", () => {
      signal?.removeEventListener("abort", onAbort);
      reject(new ApiError({ kind: "aborted" }));
    });
    xhr.send(form);
  });
  return { promise, abort: () => xhr.abort() };
}

/** Download with streamed progress; returns the received bytes as a Blob. */
export async function downloadTransfer(
  sessionId: string,
  transferId: string,
  name: string,
  onProgress: (loaded: number, total: number | null) => void,
  signal?: AbortSignal,
): Promise<Blob> {
  const token = currentAccessToken();
  const headers: Record<string, string> = { "x-request-id": requestId() };
  if (token) headers.authorization = `Bearer ${token}`;

  let response: Response;
  try {
    response = await fetch(`${apiBaseUrl()}${downloadPath(sessionId, transferId)}`, {
      headers,
      signal,
    });
  } catch (err) {
    if (signal?.aborted) throw new ApiError({ kind: "aborted" });
    throw new ApiError({ kind: "network", serverMessage: err instanceof Error ? err.message : undefined });
  }

  if (!response.ok) {
    throw parseErrorBody(
      response.status,
      await response.text(),
      response.headers.get("x-request-id"),
      downloadPath(sessionId, transferId),
    );
  }

  const lengthHeader = response.headers.get("content-length");
  const total = lengthHeader && Number.isFinite(Number(lengthHeader)) ? Number(lengthHeader) : null;

  if (!response.body) {
    const blob = await response.blob();
    onProgress(blob.size, total ?? blob.size);
    return blob;
  }

  const reader = response.body.getReader();
  const chunks: Uint8Array[] = [];
  let loaded = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    if (value) {
      chunks.push(value);
      loaded += value.byteLength;
      onProgress(loaded, total);
    }
  }
  const contentType = response.headers.get("content-type") ?? "application/octet-stream";
  void name;
  return new Blob(chunks as BlobPart[], { type: contentType });
}

/** Persist a completed download through the browser's real save dialog. */
export function saveBlob(blob: Blob, name: string): void {
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = name;
  anchor.rel = "noopener";
  document.body.appendChild(anchor);
  anchor.click();
  anchor.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}
