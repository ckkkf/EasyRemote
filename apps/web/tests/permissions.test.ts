import { describe, expect, it } from "vitest";
import {
  applyPermissionToggle,
  defaultPermissions,
  describePermissions,
  permissionsEqual,
  permissionsFromBits,
  permissionsToBits,
  summarizePermissions,
  validatePermissions,
} from "../src/lib/permissions";

describe("permission selection", () => {
  it("starts with sane defaults per mode", () => {
    expect(defaultPermissions("view")).toMatchObject({ video: true, input: false, files: false });
    expect(defaultPermissions("files")).toMatchObject({ video: false, files: true, files_write: false });
    expect(defaultPermissions("control")).toMatchObject({ video: true, input: true, clipboard: false });
  });

  it("disabling files clears write access", () => {
    const withWrite = applyPermissionToggle(defaultPermissions("control"), "files_write", true);
    expect(withWrite.files).toBe(true);
    const withoutFiles = applyPermissionToggle(withWrite, "files", false);
    expect(withoutFiles.files).toBe(false);
    expect(withoutFiles.files_write).toBe(false);
  });

  it("enabling write access enables files", () => {
    const view = defaultPermissions("view");
    const next = applyPermissionToggle(view, "files_write", true);
    expect(next.files).toBe(true);
    expect(next.files_write).toBe(true);
  });

  it("rejects an empty grant", () => {
    const empty = {
      video: false,
      audio: false,
      input: false,
      clipboard: false,
      files: false,
      files_write: false,
    };
    const result = validatePermissions(empty, "control");
    expect(result.ok).toBe(false);
    expect(result.problems[0]).toContain("至少需要授予一项权限");
  });

  it("flags write without files and view-mode input", () => {
    const broken = { ...defaultPermissions("control"), files: false, files_write: true, input: true };
    const viewResult = validatePermissions(broken, "view");
    expect(viewResult.problems).toContain("写入权限依赖文件传输权限");
    expect(viewResult.problems).toContain("仅观看模式不应授予键鼠控制");
  });

  it("round-trips the wire bit encoding", () => {
    const permissions = { ...defaultPermissions("control"), clipboard: true, files_write: true };
    const bits = permissionsToBits(permissions);
    expect(bits).toBe(63);
    expect(permissionsFromBits(bits)).toEqual(permissions);
    expect(permissionsEqual(permissionsFromBits(bits), permissions)).toBe(true);
    expect(permissionsToBits(defaultPermissions("view"))).toBe(3);
  });

  it("summarises permissions for dialog display", () => {
    const permissions = { ...defaultPermissions("control"), files_write: true };
    expect(describePermissions(permissions)).toContain("文件读写");
    expect(summarizePermissions(permissions)).toContain("查看屏幕");
    expect(summarizePermissions(permissions)).toContain("文件读写");
    expect(
      summarizePermissions({
        video: false,
        audio: false,
        input: false,
        clipboard: false,
        files: false,
        files_write: false,
      }),
    ).toBe("无权限");
  });
});
