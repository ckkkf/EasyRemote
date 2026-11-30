import { describe, expect, it } from "vitest";
import {
  DASH,
  formatBitrate,
  formatBytes,
  formatCountdown,
  formatDuration,
  formatFingerprint,
  formatFps,
  formatPercent,
  formatRelative,
  formatRtt,
  shortFingerprint,
  formatTimestamp,
  shortenId,
} from "../src/lib/format";

describe("format helpers", () => {
  it("returns the em dash for missing or non-finite values", () => {
    expect(formatBytes(null)).toBe(DASH);
    expect(formatBytes(Number.NaN)).toBe(DASH);
    expect(formatRtt(undefined)).toBe(DASH);
    expect(formatBitrate(null)).toBe(DASH);
    expect(formatPercent(Number.POSITIVE_INFINITY)).toBe(DASH);
    expect(formatFps(null)).toBe(DASH);
    expect(formatDuration(-1)).toBe(DASH);
    expect(formatTimestamp(0)).toBe(DASH);
  });

  it("formats byte sizes with binary units", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(900)).toBe("900 B");
    expect(formatBytes(1536)).toBe("1.5 KB");
    expect(formatBytes(5 * 1024 * 1024)).toBe("5.0 MB");
  });

  it("formats bitrate with Mbps above 1000 kbps", () => {
    expect(formatBitrate(320)).toBe("320 kbps");
    expect(formatBitrate(8500)).toBe("8.5 Mbps");
    expect(formatBitrate(12000)).toBe("12 Mbps");
  });

  it("formats fps from fps_x100", () => {
    expect(formatFps(5994)).toBe("59.94 fps");
    expect(formatFps(6000)).toBe("60 fps");
  });

  it("formats latency samples", () => {
    expect(formatRtt(4.25)).toBe("4.3 ms");
    expect(formatRtt(48.6)).toBe("49 ms");
  });

  it("formats durations and countdowns", () => {
    expect(formatDuration(65_000)).toBe("1:05");
    expect(formatDuration(3_725_000)).toBe("1:02:05");
    expect(formatCountdown(125_000, 0)).toBe("02:05");
    expect(formatCountdown(5_000, 10_000)).toBe("00:00");
  });

  it("formats relative timestamps deterministically", () => {
    const now = 1_700_000_000_000;
    expect(formatRelative(now - 3_000, now)).toBe("刚刚");
    expect(formatRelative(now - 90_000, now)).toBe("1 分钟前");
    expect(formatRelative(now - 3 * 3_600_000, now)).toBe("3 小时前");
    expect(formatRelative(null, now)).toBe(DASH);
  });

  it("超过 30 天改用绝对日期，不写「365 天前」", () => {
    const now = Date.UTC(2026, 10, 30, 12, 0, 0);
    const old = now - 365 * 24 * 3_600_000;
    const label = formatRelative(old, now);
    expect(label).not.toContain("天前");
    expect(label).toMatch(/\d{4}/);
  });

  it("时间在未来时退回绝对时间，不说「-5 分钟前」", () => {
    const now = Date.UTC(2026, 10, 30, 12, 0, 0);
    const future = now + 5 * 60_000;
    expect(formatRelative(future, now)).toBe(formatTimestamp(future));
  });

  it("formats fingerprints and identifiers readably", () => {
    expect(formatFingerprint("a1b2c3d4e5f60718")).toBe("A1B2 C3D4 E5F6 0718");
    expect(formatFingerprint("")).toBe(DASH);
    expect(shortFingerprint("a1b2c3d4e5f60718")).toBe("A1B2 C3D4");
    expect(shortFingerprint(null)).toBe(DASH);
    expect(shortenId("ses_0123456789abcdef", 4, 4)).toBe("ses_…cdef");
    expect(shortenId("short")).toBe("short");
  });
});
