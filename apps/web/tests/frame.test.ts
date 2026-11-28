import { describe, expect, it } from "vitest";
import {
  FrameDecoder,
  FrameError,
  FRAME_HEADER_LEN,
  FRAME_KIND_SIGNAL,
  MAX_FRAME_LEN,
  decodeSignalJson,
  encodeSignalFrame,
} from "../src/api/ws";
import { PROTOCOL_VERSION } from "../src/lib/constants";

describe("signal frame codec", () => {
  it("encodes the documented header layout", () => {
    const buffer = encodeSignalFrame({ type: "bye" });
    const view = new DataView(buffer);
    expect(view.getUint8(0)).toBe(0x45);
    expect(view.getUint8(1)).toBe(0x52);
    expect(view.getUint8(2)).toBe(1);
    expect(view.getUint8(3)).toBe(FRAME_KIND_SIGNAL);
    expect(view.getUint32(4, false)).toBe(buffer.byteLength - FRAME_HEADER_LEN);
    expect(PROTOCOL_VERSION).toBe(1);
  });

  it("decodes frames split across arbitrary chunks", () => {
    const buffer = new Uint8Array(encodeSignalFrame({ type: "pong", nonce: 3, sent_at_ms: 1, server_time_ms: 2 }));
    const decoder = new FrameDecoder();
    const first = decoder.push(buffer.subarray(0, 5));
    expect(first).toHaveLength(0);
    expect(decoder.pendingBytes).toBe(5);
    const second = decoder.push(buffer.subarray(5));
    expect(second).toHaveLength(1);
    expect(decodeSignalJson(second[0]!.payload)).toMatchObject({ type: "pong", nonce: 3 });
  });

  it("decodes multiple frames in one chunk", () => {
    const a = new Uint8Array(encodeSignalFrame({ type: "presence", device_id: "d", online: true, last_seen_ms: 1 }));
    const b = new Uint8Array(encodeSignalFrame({ type: "bye" }));
    const merged = new Uint8Array(a.length + b.length);
    merged.set(a);
    merged.set(b, a.length);
    const frames = new FrameDecoder().push(merged);
    expect(frames).toHaveLength(2);
    expect(decodeSignalJson(frames[1]!.payload).type).toBe("bye");
  });

  it("rejects bad magic, bad version and oversized payloads", () => {
    const valid = new Uint8Array(encodeSignalFrame({ type: "bye" }));
    const badMagic = valid.slice();
    badMagic[0] = 0;
    expect(() => new FrameDecoder().push(badMagic)).toThrow(FrameError);

    const badVersion = valid.slice();
    badVersion[2] = 9;
    expect(() => new FrameDecoder().push(badVersion)).toThrow(FrameError);

    const oversized = new Uint8Array(FRAME_HEADER_LEN);
    oversized.set([0x45, 0x52, 1, FRAME_KIND_SIGNAL]);
    new DataView(oversized.buffer).setUint32(4, MAX_FRAME_LEN + 1, false);
    try {
      new FrameDecoder().push(oversized);
      throw new Error("expected rejection");
    } catch (err) {
      expect(err).toBeInstanceOf(FrameError);
      expect((err as FrameError).code).toBe("too_large");
    }
  });
});
