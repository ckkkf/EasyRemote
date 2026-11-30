import { describe, expect, it } from "vitest";
import { devicePolicyLabel, devicePolicyTone, unattendedPendingLabel } from "../src/lib/device";

describe("device policy labels", () => {
  it("三种策略各有中文文案", () => {
    expect(devicePolicyLabel("approval")).toBe("需批准");
    expect(devicePolicyLabel("password")).toBe("连接码");
    expect(devicePolicyLabel("unattended")).toBe("免密");
  });

  it("未知策略原样返回，不猜", () => {
    expect(devicePolicyLabel("weird")).toBe("weird");
  });

  it("免密用警示色，其余不喧哗", () => {
    expect(devicePolicyTone("unattended")).toBe("warning");
    expect(devicePolicyTone("password")).toBe("accent");
    expect(devicePolicyTone("approval")).toBe("neutral");
    expect(devicePolicyTone("weird")).toBe("neutral");
  });

  it("免密但没本地确认时要说出来", () => {
    expect(unattendedPendingLabel({ policy: "unattended", unattended: false })).toBe("免密未确认");
    expect(unattendedPendingLabel({ policy: "unattended", unattended: true })).toBeNull();
    expect(unattendedPendingLabel({ policy: "approval", unattended: false })).toBeNull();
  });
});
