// Real loopback WebSocket integration test. The server side is a minimal
// RFC 6455 implementation written directly on node:http so the test exercises
// the documented EasyRemote frame layout over an actual TCP socket.

import { createHash } from "node:crypto";
import { createServer, type Server } from "node:http";
import type { AddressInfo, Socket } from "node:net";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import {
  FrameDecoder,
  SignalSocket,
  decodeSignalJson,
  defaultSignalUrl,
  encodeSignalFrame,
  type FrameError,
  type LatencySample,
  type SignalStatus,
} from "../src/api/ws";
import type {
  SignalClientToServer,
  SignalServerToClient,
} from "../src/api/types";

const MAGIC = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

function acceptKey(key: string): string {
  return createHash("sha1").update(key + MAGIC).digest("base64");
}

function encodeServerFrame(payload: Uint8Array, opcode = 0x2): Buffer {
  const length = payload.length;
  if (length < 126) {
    return Buffer.concat([Buffer.from([0x80 | opcode, length]), Buffer.from(payload)]);
  }
  const header = Buffer.alloc(4);
  header[0] = 0x80 | opcode;
  header[1] = 126;
  header.writeUInt16BE(length, 2);
  return Buffer.concat([header, Buffer.from(payload)]);
}

/** Minimal masked-frame reader for frames sent by the browser/Node client. */
class ClientFrameReader {
  private buffer = Buffer.alloc(0);

  constructor(private readonly onFrame: (opcode: number, payload: Buffer) => void) {}

  push(chunk: Buffer): void {
    this.buffer = Buffer.concat([this.buffer, chunk]);
    for (;;) {
      if (this.buffer.length < 2) return;
      const first = this.buffer[0]!;
      const second = this.buffer[1]!;
      const opcode = first & 0x0f;
      const masked = (second & 0x80) !== 0;
      let length = second & 0x7f;
      let offset = 2;
      if (length === 126) {
        if (this.buffer.length < 4) return;
        length = this.buffer.readUInt16BE(2);
        offset = 4;
      } else if (length === 127) {
        if (this.buffer.length < 10) return;
        length = Number(this.buffer.readBigUInt64BE(2));
        offset = 10;
      }
      const maskLength = masked ? 4 : 0;
      if (this.buffer.length < offset + maskLength + length) return;
      const mask = this.buffer.subarray(offset, offset + 4);
      const raw = Buffer.from(this.buffer.subarray(offset + maskLength, offset + maskLength + length));
      if (masked) {
        for (let index = 0; index < raw.length; index += 1) {
          raw[index] = raw[index]! ^ mask[index % 4]!;
        }
      }
      this.buffer = this.buffer.subarray(offset + maskLength + length);
      this.onFrame(opcode, raw);
    }
  }
}

const received: SignalClientToServer[] = [];
const delivered: SignalServerToClient[] = [];
let server: Server;
let port = 0;
let corruptNext = false;

function send(socket: Socket, message: SignalServerToClient): void {
  socket.write(encodeServerFrame(new Uint8Array(encodeSignalFrame(message))));
}

beforeAll(async () => {
  server = createServer((_req, res) => {
    res.writeHead(404);
    res.end("not found");
  });

  server.on("upgrade", (req, socket: Socket) => {
    const key = req.headers["sec-websocket-key"];
    if (typeof key !== "string") {
      socket.destroy();
      return;
    }
    socket.write(
      [
        "HTTP/1.1 101 Switching Protocols",
        "Upgrade: websocket",
        "Connection: Upgrade",
        `Sec-WebSocket-Accept: ${acceptKey(key)}`,
        "\r\n",
      ].join("\r\n"),
    );

    const decoder = new FrameDecoder();
    const reader = new ClientFrameReader((opcode, payload) => {
      if (opcode === 0x8) {
        socket.write(Buffer.from([0x88, 0x00]));
        socket.end();
        return;
      }
      if (opcode === 0x9) {
        socket.write(encodeServerFrame(payload, 0xa));
        return;
      }
      if (opcode !== 0x1 && opcode !== 0x2) return;
      for (const frame of decoder.push(new Uint8Array(payload))) {
        if (frame.kind !== 7) continue;
        const message = decodeSignalJson(frame.payload) as unknown as SignalClientToServer;
        received.push(message);
        delivered.push(message as unknown as SignalServerToClient);
        if (message.type === "hello") {
          if (corruptNext) {
            // A valid WebSocket binary frame carrying a frame container with
            // broken magic: the transport stays healthy, the codec must reject.
            socket.write(encodeServerFrame(new Uint8Array([0x00, 0x00, 1, 7, 0, 0, 0, 0])));
            return;
          }
          send(socket, {
            type: "welcome",
            device_id: message.device_id,
            server_time_ms: Date.now(),
            heartbeat_ms: 50,
            protocol_version: 1,
          });
          setTimeout(() => {
            send(socket, {
              type: "presence",
              device_id: "dev_peer",
              online: true,
              last_seen_ms: Date.now(),
            });
          }, 10);
        } else if (message.type === "ping") {
          send(socket, {
            type: "pong",
            nonce: message.nonce,
            sent_at_ms: message.sent_at_ms,
            server_time_ms: Date.now(),
          });
        }
      }
    });

    socket.on("data", (chunk: Buffer) => reader.push(chunk));
    socket.on("error", () => undefined);
  });

  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  port = (server.address() as AddressInfo).port;
});

afterAll(async () => {
  server.closeAllConnections();
  await new Promise<void>((resolve) => server.close(() => resolve()));
});

function waitFor(predicate: () => boolean, timeoutMs = 4000): Promise<void> {
  return new Promise((resolve, reject) => {
    const started = Date.now();
    const timer = setInterval(() => {
      if (predicate()) {
        clearInterval(timer);
        resolve();
        return;
      }
      if (Date.now() - started > timeoutMs) {
        clearInterval(timer);
        reject(new Error("timed out waiting for condition"));
      }
    }, 10);
  });
}

function makeSocket(
  state: { status: SignalStatus; events: SignalServerToClient[]; latency: LatencySample[]; error: Error | null },
): SignalSocket {
  return new SignalSocket({
    url: `ws://127.0.0.1:${port}/api/v1/ws`,
    deviceId: "dev_web_test",
    deviceToken: "tok_test",
    heartbeatMs: 40,
    reconnect: false,
    onEvent: (event) => state.events.push(event),
    onStatus: (status) => {
      state.status = status;
    },
    onLatency: (sample) => state.latency.push(sample),
    onProtocolError: (error) => {
      state.error = error;
    },
  });
}

describe("signalling socket over a real WebSocket", () => {
  it("builds a relative URL outside the browser", () => {
    expect(defaultSignalUrl()).toBe("/api/v1/ws");
  });

  it("sends hello, receives welcome/presence and measures real RTT", async () => {
    const state = {
      status: "idle" as SignalStatus,
      events: [] as SignalServerToClient[],
      latency: [] as LatencySample[],
      error: null as Error | null,
    };
    received.length = 0;
    const socket = makeSocket(state);
    socket.connect();

    await waitFor(() => state.status === "open");
    const hello = received.find((message) => message.type === "hello");
    expect(hello).toMatchObject({
      device_id: "dev_web_test",
      device_token: "tok_test",
      protocol_version: 1,
    });

    await waitFor(() => state.latency.length > 0, 3000);
    expect(state.latency[0]?.rttMs).toBeGreaterThanOrEqual(0);
    expect(socket.heartbeatLoss).toBe(0);

    await waitFor(() => state.events.some((event) => event.type === "presence"));
    const presence = state.events.find((event) => event.type === "presence");
    expect(presence).toMatchObject({ type: "presence", online: true });

    expect(socket.send({ type: "resync" })).toBe(true);
    socket.close("test done");
    await waitFor(() => state.status === "closed");
    expect(state.error).toBeNull();
  });

  it("closes the socket and reports a protocol error on a corrupt frame", async () => {
    corruptNext = true;
    const state = {
      status: "idle" as SignalStatus,
      events: [] as SignalServerToClient[],
      latency: [] as LatencySample[],
      error: null as Error | null,
    };
    const socket = makeSocket(state);
    socket.connect();
    await waitFor(() => state.error !== null, 3000);
    expect((state.error as FrameError | null)?.name).toBe("FrameError");
    await waitFor(() => state.status === "closed");
    corruptNext = false;
  });
});
