// Permission-selection logic for the "connect" dialog.
//
// The rules mirror SessionPermissions in crates/er-proto/src/capability.rs and
// add the UI-only invariants: write access implies file access, and at least
// one capability must be granted before a session can be created.

import type { SessionMode, SessionPermissions } from "../api/types";

export type PermissionKey = keyof SessionPermissions;

export interface PermissionMeta {
  key: PermissionKey;
  label: string;
  description: string;
  /** Host-side implication shown in the approval dialog. */
  sensitive: boolean;
}

export const PERMISSION_META: PermissionMeta[] = [
  {
    key: "video",
    label: "查看屏幕",
    description: "接收主机的屏幕画面。关闭后只能进行文件或剪贴板协作。",
    sensitive: false,
  },
  {
    key: "audio",
    label: "接收声音",
    description: "接收主机系统声音；需要主机端支持音频采集。",
    sensitive: false,
  },
  {
    key: "input",
    label: "控制键鼠",
    description: "向主机注入键盘与鼠标事件。主机可要求额外的 PIN 确认。",
    sensitive: true,
  },
  {
    key: "clipboard",
    label: "同步剪贴板",
    description: "双向同步文本剪贴板；敏感内容会实时经过主机。",
    sensitive: true,
  },
  {
    key: "files",
    label: "文件传输",
    description: "在会话内收发文件。仅开启此项时为只读下载。",
    sensitive: false,
  },
  {
    key: "files_write",
    label: "允许写入文件",
    description: "允许把文件写入主机目录；关闭时只能从主机下载。",
    sensitive: true,
  },
];

export function defaultPermissions(mode: SessionMode): SessionPermissions {
  switch (mode) {
    case "view":
      return { video: true, audio: true, input: false, clipboard: false, files: false, files_write: false };
    case "files":
      return { video: false, audio: false, input: false, clipboard: false, files: true, files_write: false };
    case "control":
    default:
      return { video: true, audio: true, input: true, clipboard: false, files: true, files_write: false };
  }
}

/**
 * Apply one checkbox change and enforce dependencies:
 * * turning `files` off clears `files_write`,
 * * turning `files_write` on turns `files` on.
 */
export function applyPermissionToggle(
  current: SessionPermissions,
  key: PermissionKey,
  value: boolean,
): SessionPermissions {
  const next: SessionPermissions = { ...current, [key]: value };
  if (key === "files" && !value) next.files_write = false;
  if (key === "files_write" && value) next.files = true;
  return next;
}

export interface PermissionValidation {
  ok: boolean;
  problems: string[];
}

export function validatePermissions(
  permissions: SessionPermissions,
  mode: SessionMode = "control",
): PermissionValidation {
  const problems: string[] = [];
  const granted = Object.values(permissions).some(Boolean);
  if (!granted) problems.push("至少需要授予一项权限");
  if (permissions.files_write && !permissions.files) {
    problems.push("写入权限依赖文件传输权限");
  }
  if (mode === "view" && permissions.input) {
    problems.push("仅观看模式不应授予键鼠控制");
  }
  if (mode === "files" && (permissions.video || permissions.input)) {
    problems.push("文件模式只应包含文件相关权限");
  }
  return { ok: problems.length === 0, problems };
}

/** Human-readable list used in the host approval dialog and history rows. */
export function describePermissions(permissions: SessionPermissions): string[] {
  const parts: string[] = [];
  for (const meta of PERMISSION_META) {
    if (!permissions[meta.key]) continue;
    if (meta.key === "files_write") continue;
    if (meta.key === "files") {
      parts.push(permissions.files_write ? "文件读写" : "文件下载");
      continue;
    }
    parts.push(meta.label);
  }
  return parts;
}

export function summarizePermissions(permissions: SessionPermissions): string {
  const parts = describePermissions(permissions);
  return parts.length > 0 ? parts.join(" · ") : "无权限";
}

/** Bit encoding kept in sync with SessionPermissions::to_bits in er-proto. */
export function permissionsToBits(permissions: SessionPermissions): number {
  return (
    (permissions.video ? 1 : 0) |
    ((permissions.audio ? 1 : 0) << 1) |
    ((permissions.input ? 1 : 0) << 2) |
    ((permissions.clipboard ? 1 : 0) << 3) |
    ((permissions.files ? 1 : 0) << 4) |
    ((permissions.files_write ? 1 : 0) << 5)
  );
}

export function permissionsFromBits(bits: number): SessionPermissions {
  return {
    video: (bits & 1) !== 0,
    audio: (bits & 2) !== 0,
    input: (bits & 4) !== 0,
    clipboard: (bits & 8) !== 0,
    files: (bits & 16) !== 0,
    files_write: (bits & 32) !== 0,
  };
}

export function permissionsEqual(a: SessionPermissions, b: SessionPermissions): boolean {
  return permissionsToBits(a) === permissionsToBits(b);
}
