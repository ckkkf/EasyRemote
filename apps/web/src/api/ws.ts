// WebSocket signalling client for /api/v1/ws.
//
// The control plane multiplexes JSON signalling messages inside the shared
// framing::Frame container (see crates/er-proto/src/framing.rs):
//
//   | 0..2  | magic "ER" (0x45 0x52) |
//   | 2     | container version (1)   |
//   | 3     | kind (7 = Signal)       |
//   | 4..8  | payload length (u32 BE) |
//   | 8..n  | UTF-8 JSON payload      |
//
// Plain-text JSON frames are also accepted so that a future proxy or a browser
// fallback can speak the same message set without the binary envelope.

import { apiBaseUrl } from "./http";
import type { SignalClientToServer, SignalServerToClient } from "./types";

export const FRAME_MAGIC = [0x45, 0x52] as const;
export const FRAME_VERSION = 1;
export const FRAME_KIND_SIGNAL = 7;
export const FRAME_HEADER_LEN = 8;
export const MAX_FRAME_LEN = 8 * 1024 * 1024;

export type FrameErrorCode = "bad_magic" | "bad_version" | "bad_kind" | "too_large" | "truncated";

export class FrameError extends Error {
  readonly code: FrameErrorCode;
  constructor(code: FrameErrorCode, message: string) {
    super(message);
    this.name = "FrameError";
    this.code = code;
  }
}

export interface DecodedFrame {
  kind: number;
  payload: Uint8Array;
}

/** Encode one JSON message into a Signal frame. */
export function encodeSignalFrame(message: unknown): ArrayBuffer {
  const payload = new TextEncoder().encode(JSON.stringify(message));
  if (payload.length > MAX_FRAME_LEN) {
    throw new FrameError("too_large", "signal payload exceeds MAX_FRAME_LEN");
  }
  const buffer = new ArrayBuffer(FRAME_HEADER_LEN + payload.length);
  const view = new DataView(buffer);
  view.setUint8(0, FRAME_MAGIC[0]);
  view.setUint8(1, FRAME_MAGIC[1]);
  view.setUint8(2, FRAME_VERSION);
  view.setUint8(3, FRAME_KIND_SIGNAL);
  view.setUint32(4, payload.length, false);
  new Uint8Array(buffer, FRAME_HEADER_LEN).set(payload);
  return buffer;
}

/** Incremental decoder: feed arbitrary chunks, receive complete frames. */
export class FrameDecoder {
  private buffer: Uint8Array = new Uint8Array(0);

  push(chunk: Uint8Array): DecodedFrame[] {
    const merged = new Uint8Array(this.buffer.length + chunk.length);
    merged.set(this.buffer, 0);
    merged.set(chunk, this.buffer.length);
    this.buffer = merged;

    const frames: DecodedFrame[] = [];
    for (;;) {
      if (this.buffer.length < FRAME_HEADER_LEN) break;
      const view = new DataView(this.buffer.buffer, this.buffer.byteOffset, this.buffer.byteLength);
      if (this.buffer[0] !== FRAME_MAGIC[0] || this.buffer[1] !== FRAME_MAGIC[1]) {
        throw new FrameError("bad_magic", "bad frame magic");
      }
      const version = view.getUint8(2);
      if (version !== FRAME_VERSION) {
        throw new FrameError("bad_version", `unsupported frame version ${version}`);
      }
      const kind = view.getUint8(3);
      const length = view.getUint32(4, false);
      if (length > MAX_FRAME_LEN) {
        throw new FrameError("too_large", "frame payload exceeds MAX_FRAME_LEN");
      }
      if (this.buffer.length < FRAME_HEADER_LEN + length) break;
      const payload = this.buffer.slice(FRAME_HEADER_LEN, FRAME_HEADER_LEN + length);
      frames.push({ kind, payload });
      this.buffer = this.buffer.slice(FRAME_HEADER_LEN + length);
    }
    return frames;
  }

  get pendingBytes(): number {
    return this.buffer.length;
  }
}

export function decodeSignalJson(payload: Uint8Array): SignalServerToClient {
  const text = new TextDecoder().decode(payload);
  return JSON.parse(text) as SignalServerToClient;
}

export type SignalStatus = "idle" | "connecting" | "handshaking" | "open" | "reconnecting" | "closed";

export interface LatencySample {
  /** Round-trip time in milliseconds (fractional). */
  rttMs: number;
  at: number;
  /** Heartbeat sequence number used for the measurement. */
  nonce: number;
}

export interface SignalSocketOptions {
  url: string;
  deviceId: string;
  deviceToken: string;
  protocolVersion?: number;
  /** Heartbeat period proposed before Welcome arrives. */
  heartbeatMs?: number;
  reconnect?: boolean;
  onEvent: (event: SignalServerToClient) => void;
  onStatus: (status: SignalStatus, detail?: string) => void;
  onLatency?: (sample: LatencySample) => void;
  onProtocolError?: (error: Error) => void;
  /** Injectable for tests; defaults to globalThis.WebSocket. */
  WebSocketImpl?: typeof WebSocket;
}

interface PendingPing {
  nonce: number;
  sentAt: number;
}

const DEFAULT_HEARTBEAT_MS = 15_000;
const MAX_RECONNECT_DELAY_MS = 10_000;

/**
 * Build the signalling URL from the configured API base.
 *
 * With the default relative base the socket goes to the page origin (the Vite
 * dev proxy forwards it). An absolute base (runtime override or production
 * split origin) must produce a socket on that same host, otherwise the console
 * would signal to the static host instead of the control plane.
 */
export function defaultSignalUrl(baseUrl: string = apiBaseUrl()): string {
  const base = baseUrl.replace(/\/+$/, "");
  if (/^https?:\/\//i.test(base)) {
    const parsed = new URL(base);
    const scheme = parsed.protocol === "https:" ? "wss" : "ws";
    return `${scheme}://${parsed.host}${parsed.pathname.replace(/\/+$/, "")}/ws`;
  }
  if (typeof window === "undefined") return `${base || "/api/v1"}/ws`;
  const scheme = window.location.protocol === "https:" ? "wss" : "ws";
  return `${scheme}://${window.location.host}${base}/ws`;
}

export class SignalSocket {
  private readonly options: SignalSocketOptions;
  private socket: WebSocket | null = null;
  private decoder = new FrameDecoder();
  private status: SignalStatus = "idle";
  private heartbeatTimer: ReturnType<typeof setInterval> | null = null;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private heartbeatMs: number;
  private nonce = 0;
  private pending = new Map<number, PendingPing>();
  private attempts = 0;
  private manualClose = false;
  private pongs = 0;
  private missed = 0;
  private lastError: string | null = null;

  constructor(options: SignalSocketOptions) {
    this.options = options;
    this.heartbeatMs = options.heartbeatMs ?? DEFAULT_HEARTBEAT_MS;
  }

  get currentStatus(): SignalStatus {
    return this.status;
  }

  /** Cumulative heartbeat loss ratio in [0, 1]; null before any ping. */
  get heartbeatLoss(): number | null {
    const total = this.pongs + this.missed;
    if (total === 0) return null;
    return this.missed / total;
  }

  connect(): void {
    if (this.status === "connecting" || this.status === "open" || this.status === "handshaking") return;
    const Impl = this.options.WebSocketImpl ?? (globalThis as { WebSocket?: typeof WebSocket }).WebSocket;
    if (!Impl) {
      this.setStatus("closed", "当前环境不支持 WebSocket");
      return;
    }
    this.manualClose = false;
    this.clearReconnect();
    this.decoder = new FrameDecoder();
    this.setStatus(this.attempts > 0 ? "reconnecting" : "connecting");

    let socket: WebSocket;
    try {
      socket = new Impl(this.options.url);
    } catch (err) {
      this.lastError = err instanceof Error ? err.message : "WebSocket 创建失败";
      this.setStatus("closed", this.lastError);
      this.scheduleReconnect();
      return;
    }
    socket.binaryType = "arraybuffer";
    this.socket = socket;

    socket.addEventListener("open", () => {
      this.attempts = 0;
      this.clearReconnect();
      this.setStatus("handshaking");
      this.send({
        type: "hello",
        device_id: this.options.deviceId,
        device_token: this.options.deviceToken,
        protocol_version: this.options.protocolVersion ?? 1,
      });
    });

    socket.addEventListener("message", (event: MessageEvent) => {
      void this.handleMessage(event.data);
    });

    socket.addEventListener("error", () => {
      this.lastError = "WebSocket 传输错误";
      this.options.onProtocolError?.(new Error(this.lastError));
    });

    socket.addEventListener("close", (event: CloseEvent) => {
      this.stopHeartbeat();
      this.pending.clear();
      this.socket = null;
      if (this.manualClose) {
        this.setStatus("closed");
        return;
      }
      this.setStatus("closed", `连接已关闭（code ${event.code}）`);
      this.scheduleReconnect();
    });
  }

  /** Send one signalling message; returns false when the socket is not ready. */
  send(message: SignalClientToServer): boolean {
    const socket = this.socket;
    if (!socket || socket.readyState !== 1) return false;
    try {
      socket.send(encodeSignalFrame(message));
      return true;
    } catch (err) {
      this.lastError = err instanceof Error ? err.message : "发送失败";
      this.options.onProtocolError?.(new Error(this.lastError));
      return false;
    }
  }

  close(reason = "client closed"): void {
    this.manualClose = true;
    this.stopHeartbeat();
    this.pending.clear();
    this.clearReconnect();
    if (this.socket && this.socket.readyState === 1) {
      try {
        this.socket.send(encodeSignalFrame({ type: "bye" }));
      } catch {
        // Best effort only; the socket is closing anyway.
      }
      this.socket.close(1000, reason.slice(0, 120));
    }
    this.socket = null;
    this.setStatus("closed");
  }

  private async handleMessage(data: unknown): Promise<void> {
    try {
      if (typeof data === "string") {
        this.dispatch(JSON.parse(data) as SignalServerToClient);
        return;
      }
      let bytes: Uint8Array;
      if (data instanceof ArrayBuffer) {
        bytes = new Uint8Array(data);
      } else if (data instanceof Uint8Array) {
        bytes = data;
      } else if (ArrayBuffer.isView(data)) {
        bytes = new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
      } else if (typeof Blob !== "undefined" && data instanceof Blob) {
        bytes = new Uint8Array(await data.arrayBuffer());
      } else {
        throw new FrameError("bad_kind", "unsupported WebSocket payload type");
      }

      for (const frame of this.decoder.push(bytes)) {
        if (frame.kind !== FRAME_KIND_SIGNAL) continue;
        this.dispatch(decodeSignalJson(frame.payload));
      }
    } catch (err) {
      const error = err instanceof Error ? err : new Error("无法解析信令帧");
      this.options.onProtocolError?.(error);
      this.setStatus("closed", error.message);
      this.stopHeartbeat();
      this.pending.clear();
      try {
        // 4000-4999 are the only application-defined close codes a browser
        // WebSocket accepts; 1002 would raise InvalidAccessError.
        this.socket?.close(4000, "protocol error");
      } catch {
        this.socket = null;
      }
    }
  }

  private dispatch(message: SignalServerToClient): void {
    switch (message.type) {
      case "welcome":
        this.heartbeatMs = message.heartbeat_ms > 0 ? message.heartbeat_ms : this.heartbeatMs;
        this.startHeartbeat();
        this.setStatus("open");
        break;
      case "pong": {
        const pending = this.pending.get(message.nonce);
        if (pending) {
          this.pending.delete(message.nonce);
          this.pongs += 1;
          const rttMs = Math.max(0, Date.now() - pending.sentAt);
          this.options.onLatency?.({ rttMs, at: Date.now(), nonce: message.nonce });
        }
        break;
      }
      case "error":
        this.lastError = `${message.code}: ${message.message}`;
        if (message.fatal) {
          this.options.onProtocolError?.(new Error(this.lastError));
        }
        break;
      case "kicked":
        this.options.onProtocolError?.(new Error(`设备凭证被吊销：${message.reason}`));
        this.manualClose = true;
        this.stopHeartbeat();
        this.pending.clear();
        try {
          this.socket?.close(4001, "device revoked");
        } catch {
          this.socket = null;
        }
        break;
      default:
        break;
    }
    this.options.onEvent(message);
  }

  private startHeartbeat(): void {
    this.stopHeartbeat();
    this.heartbeatTimer = setInterval(() => {
      const now = Date.now();
      for (const [nonce, ping] of this.pending) {
        if (now - ping.sentAt > this.heartbeatMs * 2) {
          this.pending.delete(nonce);
          this.missed += 1;
        }
      }
      const nonce = ++this.nonce;
      const sent = this.send({ type: "ping", nonce, sent_at_ms: now });
      if (sent) this.pending.set(nonce, { nonce, sentAt: now });
    }, this.heartbeatMs);
  }

  private stopHeartbeat(): void {
    if (this.heartbeatTimer !== null) {
      clearInterval(this.heartbeatTimer);
      this.heartbeatTimer = null;
    }
  }

  private scheduleReconnect(): void {
    if (this.options.reconnect === false || this.manualClose) return;
    this.clearReconnect();
    this.attempts += 1;
    const delay = Math.min(500 * 2 ** (this.attempts - 1), MAX_RECONNECT_DELAY_MS);
    this.setStatus("reconnecting", this.lastError ?? undefined);
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      this.connect();
    }, delay);
  }

  private clearReconnect(): void {
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
  }

  private setStatus(status: SignalStatus, detail?: string): void {
    if (this.status === status && detail === undefined) return;
    this.status = status;
    this.options.onStatus(status, detail);
  }
}
