// Parsers and header handling for the browser media fallback.
//
// The wire format is shared with the Rust side (er_proto::media_ws), so these
// tests pin the exact byte layout: a silent mismatch would show as a black
// screen with no error.

import { describe, expect, it } from "vitest";
import {
  codecStringFromSps,
  encodeFrame,
  FRAME_HEADER_LEN,
  KIND_CONTROL,
  KIND_VIDEO,
  MEDIA_HEADER_LEN,
  parseFrame,
  parseWsVideoHeader,
} from "../src/lib/mediaBridge";

function mediaPayload(options: {
  keyframe: boolean;
  frameId: number;
  timestampUs: number;
  body: Uint8Array;
  codec?: number;
}): Uint8Array {
  const header = new Uint8Array(MEDIA_HEADER_LEN);
  header[0] = 0x45;
  header[1] = 0x52;
  header[2] = 1;
  header[3] = options.keyframe ? 1 : 0;
  header[4] = options.codec ?? 1;
  const id = options.frameId;
  header[8] = (id >>> 24) & 0xff;
  header[9] = (id >>> 16) & 0xff;
  header[10] = (id >>> 8) & 0xff;
  header[11] = id & 0xff;
  // 64-bit microsecond timestamp: write the high and low 32-bit words
  // separately, because JavaScript's bit operators truncate to 32 bits.
  const ts = options.timestampUs;
  const hi = Math.floor(ts / 2 ** 32);
  const lo = ts % 2 ** 32;
  header[12] = (hi >>> 24) & 0xff;
  header[13] = (hi >>> 16) & 0xff;
  header[14] = (hi >>> 8) & 0xff;
  header[15] = hi & 0xff;
  header[16] = (lo >>> 24) & 0xff;
  header[17] = (lo >>> 16) & 0xff;
  header[18] = (lo >>> 8) & 0xff;
  header[19] = lo & 0xff;
  const out = new Uint8Array(MEDIA_HEADER_LEN + options.body.length);
  out.set(header, 0);
  out.set(options.body, MEDIA_HEADER_LEN);
  return out;
}

describe("parseFrame", () => {
  it("returns null for short or foreign buffers", () => {
    expect(parseFrame(new Uint8Array(4))).toBeNull();
    expect(parseFrame(new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8]))).toBeNull();
  });

  it("rejects a truncated payload", () => {
    const body = new Uint8Array([1, 2, 3, 4, 5]);
    const frame = new Uint8Array(encodeFrame(KIND_VIDEO, body));
    expect(parseFrame(frame.subarray(0, frame.length - 1))).toBeNull();
  });

  it("splits kind and payload", () => {
    const body = new Uint8Array([9, 8, 7]);
    const parsed = parseFrame(new Uint8Array(encodeFrame(KIND_VIDEO, body)));
    expect(parsed?.kind).toBe(KIND_VIDEO);
    expect(Array.from(parsed?.payload ?? [])).toEqual([9, 8, 7]);
  });

  it("round-trips a control frame", () => {
    const parsed = parseFrame(new Uint8Array(encodeFrame(KIND_CONTROL, new Uint8Array([1]))));
    expect(parsed?.kind).toBe(KIND_CONTROL);
  });
});

describe("parseWsVideoHeader", () => {
  it("reads keyframe, codec, frame id and timestamp", () => {
    const payload = mediaPayload({
      keyframe: true,
      frameId: 0x01020304,
      timestampUs: 1_700_000,
      body: new Uint8Array([0, 0, 0, 1, 0x65]),
    });
    const frame = parseWsVideoHeader(payload);
    expect(frame?.keyframe).toBe(true);
    expect(frame?.codec).toBe(1);
    expect(frame?.frameId).toBe(0x01020304);
    expect(frame?.timestampUs).toBe(1_700_000);
    expect(Array.from(frame?.data ?? [])).toEqual([0, 0, 0, 1, 0x65]);
  });

  it("marks delta frames", () => {
    const frame = parseWsVideoHeader(
      mediaPayload({ keyframe: false, frameId: 2, timestampUs: 5, body: new Uint8Array([1]) }),
    );
    expect(frame?.keyframe).toBe(false);
  });

  it("rejects short payloads and wrong magic", () => {
    expect(parseWsVideoHeader(new Uint8Array(MEDIA_HEADER_LEN - 1))).toBeNull();
    const payload = mediaPayload({
      keyframe: true,
      frameId: 0,
      timestampUs: 0,
      body: new Uint8Array([1]),
    });
    payload[0] = 0;
    expect(parseWsVideoHeader(payload)).toBeNull();
  });

  it("handles a timestamp above 2^32", () => {
    const ts = 2 ** 32 + 12345;
    const frame = parseWsVideoHeader(
      mediaPayload({ keyframe: true, frameId: 1, timestampUs: ts, body: new Uint8Array([1]) }),
    );
    expect(frame?.timestampUs).toBe(ts);
  });
});

describe("codecStringFromSps", () => {
  function spsBytes(profile: number, constraints: number, level: number): Uint8Array {
    return new Uint8Array([0, 0, 0, 1, 0x67, profile, constraints, level, 0x8b, 0x40, 0x00]);
  }

  it("derives avc1 profile/constraint/level", () => {
    expect(codecStringFromSps(spsBytes(0x42, 0xc0, 0x1f))).toBe("avc1.42c01f");
    expect(codecStringFromSps(spsBytes(0x64, 0x00, 0x28))).toBe("avc1.640028");
  });

  it("returns null when no SPS is present", () => {
    expect(codecStringFromSps(new Uint8Array([0, 0, 0, 1, 0x65, 0x88]))).toBeNull();
    expect(codecStringFromSps(new Uint8Array(0))).toBeNull();
  });

  it("accepts three-byte start codes", () => {
    const data = new Uint8Array([0, 0, 1, 0x67, 0x42, 0xc0, 0x1f, 0x00]);
    expect(codecStringFromSps(data)).toBe("avc1.42c01f");
  });
});

describe("frame header length", () => {
  it("matches the Rust container", () => {
    expect(FRAME_HEADER_LEN).toBe(8);
    expect(MEDIA_HEADER_LEN).toBe(20);
  });
});
