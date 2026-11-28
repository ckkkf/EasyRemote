// Browser KeyboardEvent.code -> USB HID usage id (Keyboard/Keypad page 0x07).
//
// The protocol carries HID usages rather than platform key codes, so the host can
// map them to CGKeyCode / VK / evdev without knowing which browser sent them.
// Only the codes a remote desktop actually needs are listed; anything else is
// ignored instead of being guessed.

export const MODIFIER_BITS = {
  leftCtrl: 1 << 0,
  leftShift: 1 << 1,
  leftAlt: 1 << 2,
  leftMeta: 1 << 3,
  rightCtrl: 1 << 4,
  rightShift: 1 << 5,
  rightAlt: 1 << 6,
  rightMeta: 1 << 7,
} as const;

const LETTERS = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const DIGITS = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"];

const SPECIAL: Record<string, number> = {
  Enter: 0x28,
  NumpadEnter: 0x28,
  Escape: 0x29,
  Backspace: 0x2a,
  Tab: 0x2b,
  Space: 0x2c,
  Minus: 0x2d,
  Equal: 0x2e,
  BracketLeft: 0x2f,
  BracketRight: 0x30,
  Backslash: 0x31,
  Semicolon: 0x33,
  Quote: 0x34,
  Backquote: 0x35,
  Comma: 0x36,
  Period: 0x37,
  Slash: 0x38,
  CapsLock: 0x39,
  Insert: 0x49,
  Home: 0x4a,
  PageUp: 0x4b,
  Delete: 0x4c,
  End: 0x4d,
  PageDown: 0x4e,
  ArrowRight: 0x4f,
  ArrowLeft: 0x50,
  ArrowDown: 0x51,
  ArrowUp: 0x52,
  NumLock: 0x53,
  ContextMenu: 0x65,
  ControlLeft: 0xe0,
  ShiftLeft: 0xe1,
  AltLeft: 0xe2,
  MetaLeft: 0xe3,
  ControlRight: 0xe4,
  ShiftRight: 0xe5,
  AltRight: 0xe6,
  MetaRight: 0xe7,
};

/** Modifier bit for a modifier key code, or 0. */
export function modifierBit(code: string): number {
  switch (code) {
    case "ControlLeft":
      return MODIFIER_BITS.leftCtrl;
    case "ShiftLeft":
      return MODIFIER_BITS.leftShift;
    case "AltLeft":
      return MODIFIER_BITS.leftAlt;
    case "MetaLeft":
      return MODIFIER_BITS.leftMeta;
    case "ControlRight":
      return MODIFIER_BITS.rightCtrl;
    case "ShiftRight":
      return MODIFIER_BITS.rightShift;
    case "AltRight":
      return MODIFIER_BITS.rightAlt;
    case "MetaRight":
      return MODIFIER_BITS.rightMeta;
    default:
      return 0;
  }
}

/** HID usage for a KeyboardEvent.code, or null when the key is not mapped. */
export function hidUsage(code: string): number | null {
  if (code.startsWith("Key") && code.length === 4) {
    const index = LETTERS.indexOf(code[3] ?? "");
    if (index >= 0) return 0x04 + index;
  }
  if (code.startsWith("Digit") && code.length === 6) {
    const index = DIGITS.indexOf(code[5] ?? "");
    if (index >= 0) return 0x1e + index;
  }
  if (code.startsWith("Numpad") && code.length === 7) {
    // HID numpad: 1..9 are 0x59..0x61 and 0 is 0x62.
    const ch = code[6] ?? "";
    if (ch === "0") return 0x62;
    const n = Number(ch);
    if (n >= 1 && n <= 9) return 0x58 + n;
  }
  if (code.startsWith("F") && code.length <= 3) {
    const n = Number(code.slice(1));
    if (n >= 1 && n <= 12) return 0x3a + (n - 1);
  }
  return SPECIAL[code] ?? null;
}

/** Compute the modifier bitmask from a keyboard event. */
export function modifierMask(event: {
  ctrlKey: boolean;
  shiftKey: boolean;
  altKey: boolean;
  metaKey: boolean;
}): number {
  let mask = 0;
  if (event.ctrlKey) mask |= MODIFIER_BITS.leftCtrl;
  if (event.shiftKey) mask |= MODIFIER_BITS.leftShift;
  if (event.altKey) mask |= MODIFIER_BITS.leftAlt;
  if (event.metaKey) mask |= MODIFIER_BITS.leftMeta;
  return mask;
}
