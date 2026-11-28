import { describe, expect, it } from "vitest";
import { hidUsage, modifierBit, modifierMask, MODIFIER_BITS } from "../src/lib/hid";

describe("hidUsage", () => {
  it("maps letters and digits", () => {
    expect(hidUsage("KeyA")).toBe(0x04);
    expect(hidUsage("KeyZ")).toBe(0x1d);
    expect(hidUsage("Digit1")).toBe(0x1e);
    expect(hidUsage("Digit0")).toBe(0x27);
  });

  it("maps special keys", () => {
    expect(hidUsage("Enter")).toBe(0x28);
    expect(hidUsage("Escape")).toBe(0x29);
    expect(hidUsage("Space")).toBe(0x2c);
    expect(hidUsage("ArrowUp")).toBe(0x52);
    expect(hidUsage("ArrowLeft")).toBe(0x50);
    expect(hidUsage("Tab")).toBe(0x2b);
  });

  it("maps function keys", () => {
    expect(hidUsage("F1")).toBe(0x3a);
    expect(hidUsage("F12")).toBe(0x45);
    expect(hidUsage("F13")).toBeNull();
  });

  it("maps numpad digits", () => {
    expect(hidUsage("Numpad1")).toBe(0x59);
    expect(hidUsage("Numpad0")).toBe(0x62);
  });

  it("returns null for unmapped keys instead of guessing", () => {
    expect(hidUsage("IntlBackslash")).toBeNull();
    expect(hidUsage("MediaPlayPause")).toBeNull();
    expect(hidUsage("Key")).toBeNull();
  });
});

describe("modifiers", () => {
  it("maps modifier keys to bits", () => {
    expect(modifierBit("ControlLeft")).toBe(MODIFIER_BITS.leftCtrl);
    expect(modifierBit("ShiftRight")).toBe(MODIFIER_BITS.rightShift);
    expect(modifierBit("KeyA")).toBe(0);
  });

  it("builds a mask from a keyboard event", () => {
    expect(modifierMask({ ctrlKey: true, shiftKey: false, altKey: false, metaKey: false })).toBe(
      MODIFIER_BITS.leftCtrl,
    );
    expect(modifierMask({ ctrlKey: true, shiftKey: true, altKey: false, metaKey: false })).toBe(
      MODIFIER_BITS.leftCtrl | MODIFIER_BITS.leftShift,
    );
    expect(modifierMask({ ctrlKey: false, shiftKey: false, altKey: false, metaKey: false })).toBe(0);
  });
});
