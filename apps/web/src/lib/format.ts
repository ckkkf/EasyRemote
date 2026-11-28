// Display formatters. Every helper returns the em dash for missing data: the
// console must never invent a number when the control plane has none.

export const DASH = "—";

export function isFiniteNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

export function formatMetric(
  value: number | null | undefined,
  unit = "",
  fractionDigits = 0,
): string {
  if (!isFiniteNumber(value)) return DASH;
  const text = value.toFixed(fractionDigits);
  return unit ? `${text} ${unit}` : text;
}

/** Video profile fps are carried as fps_x100 (5994 => 59.94). */
export function formatFps(fpsX100: number | null | undefined): string {
  if (!isFiniteNumber(fpsX100)) return DASH;
  return `${(fpsX100 / 100).toFixed(fpsX100 % 100 === 0 ? 0 : 2)} fps`;
}

export function formatRtt(ms: number | null | undefined): string {
  if (!isFiniteNumber(ms)) return DASH;
  if (ms < 10) return `${ms.toFixed(1)} ms`;
  return `${Math.round(ms)} ms`;
}

/** Bitrate as reported in kbit/s. */
export function formatBitrate(kbps: number | null | undefined): string {
  if (!isFiniteNumber(kbps)) return DASH;
  if (kbps >= 1000) {
    const scaled = Number((kbps / 1000).toFixed(2));
    return `${scaled} Mbps`;
  }
  return `${Math.round(kbps)} kbps`;
}

export function formatPercent(ratio: number | null | undefined, digits = 1): string {
  if (!isFiniteNumber(ratio)) return DASH;
  return `${(ratio * 100).toFixed(digits)}%`;
}

const BYTE_UNITS = ["B", "KB", "MB", "GB", "TB"] as const;

export function formatBytes(bytes: number | null | undefined): string {
  if (!isFiniteNumber(bytes) || bytes < 0) return DASH;
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < BYTE_UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const digits = unit === 0 ? 0 : value < 10 ? 1 : 0;
  return `${value.toFixed(digits)} ${BYTE_UNITS[unit]}`;
}

/** Duration of a live or finished session, mm:ss / h:mm:ss. */
export function formatDuration(ms: number | null | undefined): string {
  if (!isFiniteNumber(ms) || ms < 0) return DASH;
  const totalSeconds = Math.floor(ms / 1000);
  const hours = Math.floor(totalSeconds / 3600);
  const minutes = Math.floor((totalSeconds % 3600) / 60);
  const seconds = totalSeconds % 60;
  const mm = String(minutes).padStart(2, "0");
  const ss = String(seconds).padStart(2, "0");
  return hours > 0 ? `${hours}:${mm}:${ss}` : `${minutes}:${ss}`;
}

export function formatUptime(seconds: number | null | undefined): string {
  if (!isFiniteNumber(seconds) || seconds < 0) return DASH;
  const days = Math.floor(seconds / 86400);
  const hours = Math.floor((seconds % 86400) / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  if (days > 0) return `${days} 天 ${hours} 小时`;
  if (hours > 0) return `${hours} 小时 ${minutes} 分`;
  return `${minutes} 分`;
}

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

/** Relative time for last_seen values; `now` is injectable for tests. */
export function formatRelative(ms: number | null | undefined, now = Date.now()): string {
  if (!isFiniteNumber(ms) || ms <= 0) return DASH;
  const delta = now - ms;
  if (delta < 0) return formatTimestamp(ms);
  if (delta < 10_000) return "刚刚";
  if (delta < MINUTE) return `${Math.floor(delta / 1000)} 秒前`;
  if (delta < HOUR) return `${Math.floor(delta / MINUTE)} 分钟前`;
  if (delta < DAY) return `${Math.floor(delta / HOUR)} 小时前`;
  if (delta < 30 * DAY) return `${Math.floor(delta / DAY)} 天前`;
  return formatTimestamp(ms);
}

export function formatTimestamp(ms: number | null | undefined): string {
  if (!isFiniteNumber(ms) || ms <= 0) return DASH;
  const date = new Date(ms);
  if (Number.isNaN(date.getTime())) return DASH;
  return new Intl.DateTimeFormat("zh-CN", {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
    hour12: false,
  }).format(date);
}

export function formatTime(ms: number | null | undefined): string {
  if (!isFiniteNumber(ms) || ms <= 0) return DASH;
  const date = new Date(ms);
  if (Number.isNaN(date.getTime())) return DASH;
  return new Intl.DateTimeFormat("zh-CN", {
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
    hour12: false,
  }).format(date);
}

/** Countdown for session expiry, e.g. "02:31". */
export function formatCountdown(expiresAt: number | null | undefined, now = Date.now()): string {
  if (!isFiniteNumber(expiresAt)) return DASH;
  const remaining = Math.max(0, expiresAt - now);
  const totalSeconds = Math.floor(remaining / 1000);
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}`;
}

/** Display helper that keeps IDs readable without altering them. */
export function shortenId(id: string, head = 6, tail = 4): string {
  if (id.length <= head + tail + 1) return id;
  return `${id.slice(0, head)}…${id.slice(-tail)}`;
}

/** Compact fingerprint for list rows; the detail page shows the full value. */
export function shortFingerprint(fingerprint: string | null | undefined, groups = 2): string {
  const full = formatFingerprint(fingerprint);
  if (full === DASH) return DASH;
  const parts = full.split(" ");
  return parts.slice(0, groups).join(" ");
}

/** Fingerprint is 16 hex chars; format as 4 groups for out-of-band readout. */
export function formatFingerprint(fingerprint: string | null | undefined): string {
  if (!fingerprint) return DASH;
  const clean = fingerprint.replace(/[^0-9a-fA-F]/g, "").toUpperCase();
  if (clean.length === 0) return DASH;
  return clean.match(/.{1,4}/g)?.join(" ") ?? clean;
}
