// WebSocket media fallback for browser controllers.
//
// A browser cannot open the UDP peer session, so the host publishes encoded
// access units through the control plane's media bridge. This module turns that
// stream into pixels:
//
//   ER frame container -> 20-byte media header -> Annex-B access unit
//     -> WebCodecs VideoDecoder -> canvas
//
// Everything here is measured, never guessed: the stats object only counts
// frames that actually arrived and pictures the decoder actually produced.
// When WebCodecs is missing the caller is told so instead of being shown a
// placeholder image.

export const FRAME_MAGIC = [0x45, 0x52] as const;
export const FRAME_HEADER_LEN = 8;
export const MEDIA_HEADER_LEN = 20;
export const KIND_VIDEO = 4;
export const KIND_CONTROL = 1;
export const KIND_SIGNAL = 7;
export const FLAG_KEYFRAME = 0x01;

export interface FrameContainer {
  kind: number;
  payload: Uint8Array;
}

export interface WsVideoFrame {
  keyframe: boolean;
  codec: number;
  frameId: number;
  timestampUs: number;
  data: Uint8Array;
}

export interface MediaStats {
  /** Frames that arrived on the wire. */
  framesReceived: number;
  /** Pictures the decoder produced and we drew. */
  framesDecoded: number;
  keyframes: number;
  decodeErrors: number;
  droppedBeforeKeyframe: number;
  width: number;
  height: number;
  /** performance.now() of the last drawn picture. */
  lastFrameAt: number;
  /** Measured inter-frame interval in ms (smoothed). */
  frameIntervalMs: number;
  /** Bitrate of the last second, kbit/s. */
  bitrateKbps: number;
  codec: string;
  /** Input events this client actually sent (diagnostic; never a guess). */
  inputsSent: number;
  /** Session PIN gate as reported by the host. */
  pinState: "none" | "required" | "verified" | "rejected";
  /** Attempts the host says are left after a rejection. */
  pinAttemptsLeft: number;
  status: "idle" | "connecting" | "waiting-keyframe" | "streaming" | "error" | "unsupported";
  error: string | null;
}

export function emptyStats(): MediaStats {
  return {
    framesReceived: 0,
    framesDecoded: 0,
    keyframes: 0,
    decodeErrors: 0,
    droppedBeforeKeyframe: 0,
    width: 0,
    height: 0,
    lastFrameAt: 0,
    frameIntervalMs: 0,
    bitrateKbps: 0,
    codec: "",
    inputsSent: 0,
    pinState: "none",
    pinAttemptsLeft: 0,
    status: "idle",
    error: null,
  };
}

/** Read a byte, treating out-of-range access as 0 (the buffer is checked first). */
function byteAt(data: Uint8Array, index: number): number {
  return data[index] ?? 0;
}

function readU32(data: Uint8Array, offset: number): number {
  return (
    ((byteAt(data, offset) << 24) |
      (byteAt(data, offset + 1) << 16) |
      (byteAt(data, offset + 2) << 8) |
      byteAt(data, offset + 3)) >>>
    0
  );
}

/** Split one ER frame container. Returns null when the buffer is incomplete. */
export function parseFrame(bytes: Uint8Array): FrameContainer | null {
  if (bytes.length < FRAME_HEADER_LEN) return null;
  if (byteAt(bytes, 0) !== FRAME_MAGIC[0] || byteAt(bytes, 1) !== FRAME_MAGIC[1]) return null;
  if (byteAt(bytes, 2) !== 1) return null;
  const kind = byteAt(bytes, 3);
  const length = readU32(bytes, 4);
  if (bytes.length < FRAME_HEADER_LEN + length) return null;
  return { kind, payload: bytes.subarray(FRAME_HEADER_LEN, FRAME_HEADER_LEN + length) };
}

/** Split the 20-byte media header from one access unit. */
export function parseWsVideoHeader(payload: Uint8Array): WsVideoFrame | null {
  if (payload.length < MEDIA_HEADER_LEN) return null;
  if (byteAt(payload, 0) !== FRAME_MAGIC[0] || byteAt(payload, 1) !== FRAME_MAGIC[1]) return null;
  if (byteAt(payload, 2) !== 1) return null;
  const flags = byteAt(payload, 3);
  const codec = byteAt(payload, 4);
  const frameId = readU32(payload, 8);
  // 64-bit timestamp, but microsecond resolution means the high word is 0 for
  // any session shorter than ~35 minutes; combine both words to be safe.
  const hi = readU32(payload, 12);
  const lo = readU32(payload, 16);
  const timestampUs = hi * 2 ** 32 + lo;
  return {
    keyframe: (flags & FLAG_KEYFRAME) !== 0,
    codec,
    frameId,
    timestampUs,
    data: payload.subarray(MEDIA_HEADER_LEN),
  };
}

/**
 * Derive the WebCodecs codec string from an Annex-B SPS.
 *
 * Without it the decoder would have to be configured with a guess, and a wrong
 * profile string makes Chrome refuse the stream outright.
 */
export function codecStringFromSps(data: Uint8Array): string | null {
  for (let i = 0; i + 4 < data.length; i += 1) {
    const startCode =
      byteAt(data, i) === 0 &&
      byteAt(data, i + 1) === 0 &&
      (byteAt(data, i + 2) === 1 || (byteAt(data, i + 2) === 0 && byteAt(data, i + 3) === 1));
    if (!startCode) continue;
    const nalIndex = byteAt(data, i + 2) === 1 ? i + 3 : i + 4;
    const nalType = byteAt(data, nalIndex) & 0x1f;
    if (nalType !== 7) continue;
    if (nalIndex + 3 >= data.length) return null;
    const profile = byteAt(data, nalIndex + 1);
    const constraints = byteAt(data, nalIndex + 2);
    const level = byteAt(data, nalIndex + 3);
    const hex = (value: number) => value.toString(16).padStart(2, "0");
    return `avc1.${hex(profile)}${hex(constraints)}${hex(level)}`;
  }
  return null;
}

export interface MediaBridgeOptions {
  /** e.g. ws://127.0.0.1:8787/api/v1/sessions/<id>/media */
  url: string;
  deviceId: string;
  deviceToken: string;
  sessionId: string;
  canvas: HTMLCanvasElement;
  onStats?: (stats: MediaStats) => void;
}

export class MediaBridge {
  private socket: WebSocket | null = null;
  private decoder: VideoDecoder | null = null;
  private stats: MediaStats = emptyStats();
  private buffer = new Uint8Array(0);
  private codecConfigured = false;
  private pendingKeyframeRequest = false;
  private lastByteWindow = { at: 0, bytes: 0 };
  private closed = false;

  constructor(private readonly options: MediaBridgeOptions) {}

  static isSupported(): boolean {
    return typeof globalThis.VideoDecoder === "function";
  }

  getStats(): MediaStats {
    return { ...this.stats };
  }

  start(): void {
    if (!MediaBridge.isSupported()) {
      this.update({ status: "unsupported", error: "此浏览器不支持 WebCodecs，无法显示画面" });
      return;
    }
    this.update({ status: "connecting" });
    const socket = new WebSocket(this.options.url);
    socket.binaryType = "arraybuffer";
    this.socket = socket;

    socket.onopen = () => {
      console.info(`[easyremote] media bridge open ${this.options.url}`);
      const join = {
        type: "join",
        device_id: this.options.deviceId,
        device_token: this.options.deviceToken,
        session_id: this.options.sessionId,
        role: "controller",
        protocol_version: 1,
      };
      socket.send(encodeSignal(join));
    };
    socket.onmessage = (event) => {
      if (typeof event.data === "string") return;
      this.onBytes(new Uint8Array(event.data as ArrayBuffer));
    };
    socket.onerror = () => {
      // The browser deliberately hides the reason from script; the close event
      // that follows carries the code, which is what actually diagnoses a
      // rejected upgrade (1006 = transport, 1008 = policy, etc.).
      this.update({ status: "error", error: "媒体通道连接失败" });
    };
    socket.onclose = (event) => {
      if (this.closed) return;
      const detail = `媒体通道关闭 code=${event.code} reason=${event.reason || "无"} wasClean=${event.wasClean}`;
      console.warn(`[easyremote] ${detail} url=${this.options.url}`);
      if (this.stats.framesDecoded === 0) {
        this.update({ status: "error", error: detail });
      } else {
        this.update({ status: "error", error: detail });
      }
    };
  }

  stop(): void {
    this.closed = true;
    this.decoder?.close();
    this.decoder = null;
    this.socket?.close();
    this.socket = null;
  }

  /** Announce this controller to the host (PeerMessage::Hello). */
  private sendHello(): void {
    if (!this.socket || this.socket.readyState !== WebSocket.OPEN) return;
    const hello = {
      type: "hello",
      protocol_version: 1,
      device_name: navigator.userAgent.slice(0, 64),
      platform: "web",
      app_version: "0.1.0",
      capabilities: {
        platform: "web",
        os_version: navigator.userAgent,
        arch: "wasm32",
        app_version: "0.1.0",
        can_host: false,
        can_control: true,
        capture_backends: [],
        encoders: [],
        decoders: ["h264"],
        audio_capture: false,
        audio_playback: true,
        clipboard_text: true,
        clipboard_image: false,
        file_transfer: true,
        gamepad: false,
        multiple_displays: false,
        hardware_cursor: false,
      },
      requested: {
        video: true,
        audio: true,
        input: true,
        clipboard: false,
        files: true,
        files_write: false,
      },
    };
    const payload = new TextEncoder().encode(JSON.stringify(hello));
    this.socket.send(encodeFrame(KIND_CONTROL, payload));
  }

  /**
   * Forward one input event to the host.
   *
   * The payload is a PeerMessage::Input, the same shape a native controller
   * sends, so the host injects it through the same InputSession.
   */
  sendInput(event: unknown): void {
    if (!this.socket || this.socket.readyState !== WebSocket.OPEN) {
      console.warn("[easyremote] input dropped: media bridge is not open");
      return;
    }
    const payload = new TextEncoder().encode(JSON.stringify({ type: "input", event }));
    this.socket.send(encodeFrame(KIND_CONTROL, payload));
    this.stats.inputsSent += 1;
    this.publish();
  }

  /** Ask the host for a fresh IDR (sent as a control frame on the same socket). */
  requestKeyframe(reason: string): void {
    if (!this.socket || this.socket.readyState !== WebSocket.OPEN) return;
    const payload = new TextEncoder().encode(
      JSON.stringify({ type: "request_keyframe", reason }),
    );
    this.socket.send(encodeFrame(KIND_CONTROL, payload));
  }

  private onBytes(bytes: Uint8Array): void {
    // A WebSocket message may hold several containers or a partial one.
    const merged = new Uint8Array(this.buffer.length + bytes.length);
    merged.set(this.buffer, 0);
    merged.set(bytes, this.buffer.length);
    this.buffer = merged;

    for (;;) {
      const frame = parseFrame(this.buffer);
      if (!frame) break;
      const consumed = FRAME_HEADER_LEN + frame.payload.length;
      this.buffer = this.buffer.subarray(consumed);
      this.onFrame(frame);
    }
  }

  private onFrame(frame: FrameContainer): void {
    if (frame.kind === KIND_SIGNAL) {
      this.onSignal(frame.payload);
      return;
    }
    if (frame.kind === KIND_CONTROL) {
      this.onControl(frame.payload);
      return;
    }
    if (frame.kind !== KIND_VIDEO) return;
    const video = parseWsVideoHeader(frame.payload);
    if (!video) return;

    this.stats.framesReceived += 1;
    this.accountBytes(video.data.length);

    // A decoder needs a self-contained IDR to start; before that every delta
    // frame is useless, so drop them and ask for a keyframe once.
    if (!this.codecConfigured && !video.keyframe) {
      this.stats.droppedBeforeKeyframe += 1;
      this.update({ status: "waiting-keyframe" });
      this.askForKeyframe("waiting for the first IDR");
      return;
    }
    if (!this.ensureDecoder(video)) return;

    if (video.keyframe) this.stats.keyframes += 1;
    try {
      this.decoder?.decode(
        new EncodedVideoChunk({
          type: video.keyframe ? "key" : "delta",
          timestamp: video.timestampUs,
          data: video.data,
        }),
      );
      this.update({ status: "streaming" });
    } catch (err) {
      this.stats.decodeErrors += 1;
      this.update({ error: String(err) });
      this.resetDecoder();
    }
  }

  /** Host-side peer messages that matter to the viewer (PIN gate, end). */
  private onControl(payload: Uint8Array): void {
    let message: { type?: string; requires_pin?: boolean; ok?: boolean; attempts_left?: number; reason?: string };
    try {
      message = JSON.parse(new TextDecoder().decode(payload)) as typeof message;
    } catch {
      return;
    }
    switch (message.type) {
      case "hello_ack":
        if (message.requires_pin) {
          this.update({ pinState: "required", pinAttemptsLeft: 3 });
        }
        break;
      case "pin_required":
        this.update({
          pinState: "required",
          pinAttemptsLeft: message.attempts_left ?? 3,
        });
        break;
      case "pin_result":
        if (message.ok) {
          this.update({ pinState: "verified" });
        } else {
          this.update({
            pinState: "rejected",
            pinAttemptsLeft: message.attempts_left ?? 0,
          });
        }
        break;
      case "end":
        this.update({ status: "error", error: message.reason ?? "主机结束了会话" });
        break;
      default:
        break;
    }
  }

  /** Submit the session PIN to the host. */
  submitPin(pin: string): void {
    if (!this.socket || this.socket.readyState !== WebSocket.OPEN) return;
    const payload = new TextEncoder().encode(JSON.stringify({ type: "pin_submit", pin }));
    this.socket.send(encodeFrame(KIND_CONTROL, payload));
  }

  /**
   * Bridge handshake replies. They used to be dropped, which made a rejected
   * Join look like a dead network: the canvas stayed on "connecting" with no
   * explanation.
   */
  private onSignal(payload: Uint8Array): void {
    let message: { type?: string; code?: string; message?: string; peer_present?: boolean };
    try {
      message = JSON.parse(new TextDecoder().decode(payload)) as typeof message;
    } catch {
      return;
    }
    if (message.type === "joined") {
      console.info(
        `[easyremote] media bridge joined (peer_present=${message.peer_present ?? false})`,
      );
      this.update({ status: "waiting-keyframe" });
      // The host waits for the controller's peer Hello before it starts capture:
      // that message carries the capabilities and the permissions being asked
      // for. Without it the room is joined but nothing is ever streamed.
      this.sendHello();
      return;
    }
    if (message.type === "error") {
      const detail = `桥接拒绝：${message.code ?? "未知"} ${message.message ?? ""}`.trim();
      console.warn(`[easyremote] ${detail}`);
      this.update({ status: "error", error: detail });
    }
  }

  private ensureDecoder(video: WsVideoFrame): boolean {
    if (this.decoder && this.codecConfigured) return true;
    const codec = codecStringFromSps(video.data);
    if (!codec) {
      this.stats.droppedBeforeKeyframe += 1;
      return false;
    }
    const decoder = new VideoDecoder({
      output: (frame) => this.draw(frame),
      error: (err) => {
        this.stats.decodeErrors += 1;
        this.update({ error: String(err) });
        this.resetDecoder();
      },
    });
    try {
      decoder.configure({
        codec,
        optimizeForLatency: true,
        avc: { format: "annexb" },
      } as VideoDecoderConfig);
    } catch (err) {
      this.update({ status: "error", error: `解码器无法配置（${codec}）：${String(err)}` });
      return false;
    }
    this.decoder = decoder;
    this.codecConfigured = true;
    this.update({ codec });
    return true;
  }

  private resetDecoder(): void {
    try {
      this.decoder?.close();
    } catch {
      // already closed
    }
    this.decoder = null;
    this.codecConfigured = false;
    this.update({ status: "waiting-keyframe" });
    this.askForKeyframe("decoder reset");
  }

  private askForKeyframe(reason: string): void {
    if (this.pendingKeyframeRequest) return;
    this.pendingKeyframeRequest = true;
    this.requestKeyframe(reason);
    setTimeout(() => {
      this.pendingKeyframeRequest = false;
    }, 1_000);
  }

  private draw(frame: VideoFrame): void {
    const canvas = this.options.canvas;
    if (canvas.width !== frame.displayWidth || canvas.height !== frame.displayHeight) {
      canvas.width = frame.displayWidth;
      canvas.height = frame.displayHeight;
    }
    const ctx = canvas.getContext("2d");
    if (ctx) ctx.drawImage(frame, 0, 0);
    const now = performance.now();
    const previous = this.stats.lastFrameAt;
    if (previous > 0) {
      const delta = now - previous;
      this.stats.frameIntervalMs =
        this.stats.frameIntervalMs === 0 ? delta : this.stats.frameIntervalMs * 0.8 + delta * 0.2;
    }
    this.stats.framesDecoded += 1;
    this.stats.lastFrameAt = now;
    this.stats.width = frame.displayWidth;
    this.stats.height = frame.displayHeight;
    this.pendingKeyframeRequest = false;
    frame.close();
    this.publish();
  }

  private accountBytes(bytes: number): void {
    const now = performance.now();
    if (this.lastByteWindow.at === 0) {
      this.lastByteWindow = { at: now, bytes };
      return;
    }
    this.lastByteWindow.bytes += bytes;
    const elapsed = now - this.lastByteWindow.at;
    if (elapsed >= 1_000) {
      this.stats.bitrateKbps = Math.round((this.lastByteWindow.bytes * 8) / elapsed);
      this.lastByteWindow = { at: now, bytes: 0 };
    }
  }

  private update(patch: Partial<MediaStats>): void {
    this.stats = { ...this.stats, ...patch };
    this.publish();
  }

  private publish(): void {
    this.options.onStats?.(this.getStats());
    // Exposed for automated checks; the UI reads the same numbers.
    (globalThis as unknown as { __erMediaStats?: MediaStats }).__erMediaStats = this.getStats();
  }
}

export function encodeFrame(kind: number, payload: Uint8Array): ArrayBuffer {
  const buffer = new ArrayBuffer(FRAME_HEADER_LEN + payload.length);
  const view = new Uint8Array(buffer);
  view[0] = FRAME_MAGIC[0];
  view[1] = FRAME_MAGIC[1];
  view[2] = 1;
  view[3] = kind;
  const length = payload.length;
  view[4] = (length >>> 24) & 0xff;
  view[5] = (length >>> 16) & 0xff;
  view[6] = (length >>> 8) & 0xff;
  view[7] = length & 0xff;
  view.set(payload, FRAME_HEADER_LEN);
  return buffer;
}

function encodeSignal(value: unknown): ArrayBuffer {
  return encodeFrame(KIND_SIGNAL, new TextEncoder().encode(JSON.stringify(value)));
}

/** Build the bridge URL for a session from the console's API base. */
export function mediaBridgeUrl(sessionId: string): string {
  const base = typeof window !== "undefined" ? window.location : null;
  const scheme = base && base.protocol === "https:" ? "wss" : "ws";
  const host = base?.host ?? "127.0.0.1:8787";
  return `${scheme}://${host}/api/v1/sessions/${encodeURIComponent(sessionId)}/media`;
}
