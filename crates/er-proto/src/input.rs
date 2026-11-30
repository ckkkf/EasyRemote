//! Platform-neutral input event model.
//!
//! Representation choices:
//! * keyboard uses HID usage codes (USB HID Usage Tables 1.12, Keyboard/Keypad
//!   page 0x07). HID is the only neutral layout-aware code set shared by Windows,
//!   macOS, Linux, Android and browsers, so it keeps the protocol stable when a
//!   new platform joins;
//! * pointer coordinates are normalised to the selected display in 0.0-1.0 range
//!   for absolute mode, and raw deltas in "counts" for relative mode;
//! * gamepad state is transmitted as a snapshot (buttons bitmask + 6 axes) which
//!   is idempotent and therefore tolerant to packet loss.

use er_core::error::{EasyRemoteError, ErrorCode, Result};
use serde::{Deserialize, Serialize};

/// HID keyboard usage code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct KeyCode(pub u16);

impl KeyCode {
    pub const fn new(usage: u16) -> Self {
        Self(usage)
    }
    /// HID usage id (low byte), 0 when out of range.
    pub const fn hid(&self) -> u8 {
        if self.0 <= 0xff {
            self.0 as u8
        } else {
            0
        }
    }
    /// Modifier bit index (0xE0..0xE7 -> 0..7) when this is a modifier key.
    pub const fn modifier_bit(&self) -> Option<u8> {
        if self.0 >= 0xe0 && self.0 <= 0xe7 {
            Some((self.0 - 0xe0) as u8)
        } else {
            None
        }
    }
}

/// Modifier state bits carried alongside key events.
pub mod modifiers {
    pub const LEFT_CTRL: u8 = 1 << 0;
    pub const LEFT_SHIFT: u8 = 1 << 1;
    pub const LEFT_ALT: u8 = 1 << 2;
    pub const LEFT_META: u8 = 1 << 3;
    pub const RIGHT_CTRL: u8 = 1 << 4;
    pub const RIGHT_SHIFT: u8 = 1 << 5;
    pub const RIGHT_ALT: u8 = 1 << 6;
    pub const RIGHT_META: u8 = 1 << 7;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TouchPhase {
    Down,
    Move,
    Up,
    Cancel,
}

/// Gamepad buttons as a compact bitmask; layout follows the HID "Game Pad"
/// page but is flattened to avoid sending descriptors.
pub mod gamepad_buttons {
    pub const A: u32 = 1 << 0;
    pub const B: u32 = 1 << 1;
    pub const X: u32 = 1 << 2;
    pub const Y: u32 = 1 << 3;
    pub const LB: u32 = 1 << 4;
    pub const RB: u32 = 1 << 5;
    pub const BACK: u32 = 1 << 6;
    pub const START: u32 = 1 << 7;
    pub const GUIDE: u32 = 1 << 8;
    pub const LEFT_STICK: u32 = 1 << 9;
    pub const RIGHT_STICK: u32 = 1 << 10;
    pub const DPAD_UP: u32 = 1 << 11;
    pub const DPAD_DOWN: u32 = 1 << 12;
    pub const DPAD_LEFT: u32 = 1 << 13;
    pub const DPAD_RIGHT: u32 = 1 << 14;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GamepadState {
    pub buttons: u32,
    /// [LX, LY, RX, RY, LT, RT], full-range -32768..=32767.
    pub axes: [i16; 6],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputEvent {
    Key {
        code: KeyCode,
        pressed: bool,
        modifiers: u8,
    },
    /// Text input for IME / non-ASCII paths. The host injects the text as a
    /// paste-like sequence when the platform allows it.
    Text {
        text: String,
    },
    PointerMove {
        /// Absolute: 0.0-1.0 within the selected display. Relative: raw delta.
        x: f32,
        y: f32,
        absolute: bool,
        display: u8,
    },
    PointerButton {
        button: MouseButton,
        pressed: bool,
    },
    Wheel {
        delta_x: i32,
        delta_y: i32,
    },
    Touch {
        id: u32,
        phase: TouchPhase,
        x: f32,
        y: f32,
        pressure: f32,
    },
    Gamepad {
        index: u8,
        state: GamepadState,
    },
    /// Releases every key/button previously pressed by the controller; sent on
    /// disconnect so the host never keeps a stuck modifier.
    ReleaseAll,
}

impl InputEvent {
    /// Cheap sanity checks applied on the receiving side before injection.
    pub fn validate(&self) -> Result<()> {
        match self {
            InputEvent::Key { code, .. } if code.0 > 0x0fff => {
                return Err(EasyRemoteError::new(
                    ErrorCode::InputUnsupportedEvent,
                    format!("key usage {} out of range", code.0),
                ));
            }
            InputEvent::Text { text } if text.len() > 16 * 1024 => {
                return Err(EasyRemoteError::new(
                    ErrorCode::InputUnsupportedEvent,
                    "text event too large",
                ));
            }
            InputEvent::PointerMove { x, y, absolute, .. } => {
                if *absolute && (!(0.0..=1.0).contains(x) || !(0.0..=1.0).contains(y)) {
                    return Err(EasyRemoteError::new(
                        ErrorCode::InputUnsupportedEvent,
                        "absolute pointer coordinates must be within 0..1",
                    ));
                }
                if !x.is_finite() || !y.is_finite() {
                    return Err(EasyRemoteError::new(
                        ErrorCode::InputUnsupportedEvent,
                        "pointer coordinates must be finite",
                    ));
                }
            }
            InputEvent::Touch {
                id, x, y, pressure, ..
            } => {
                if *id > 10 {
                    return Err(EasyRemoteError::new(
                        ErrorCode::InputUnsupportedEvent,
                        "touch id out of range",
                    ));
                }
                if !x.is_finite() || !y.is_finite() {
                    return Err(EasyRemoteError::new(
                        ErrorCode::InputUnsupportedEvent,
                        "touch coordinates must be finite",
                    ));
                }
                if !(0.0..=1.0).contains(pressure) {
                    return Err(EasyRemoteError::new(
                        ErrorCode::InputUnsupportedEvent,
                        "pressure must be within 0..1",
                    ));
                }
            }
            InputEvent::Gamepad { index, .. } if *index > 7 => {
                return Err(EasyRemoteError::new(
                    ErrorCode::InputUnsupportedEvent,
                    "gamepad index out of range",
                ));
            }
            _ => {}
        }
        Ok(())
    }

    /// 这个事件会不会改变键盘状态（会话结束时要把按住的键放开）。
    ///
    /// **现状（2026-11-30）：没有调用方。** 那个「会话结束时放开按住的键」的机制
    /// 在 `er-input::InputSession` 里：它自己记按住集合，`release_all()` 统一放开
    /// （`injector.rs` 的 `ReleaseAll` 分支与 Drop 都会调）。所以**没有东西漏放**。
    ///
    /// 留着是因为它把「哪些事件算键盘」写成了可执行的判断——
    /// 以后谁要在协议层做统计或过滤，先问它一句，别自己列 match。
    pub fn is_keyboard(&self) -> bool {
        matches!(self, InputEvent::Key { .. } | InputEvent::Text { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_modifier_detection() {
        assert_eq!(KeyCode::new(0xe1).modifier_bit(), Some(1));
        assert_eq!(KeyCode::new(0x04).modifier_bit(), None);
        assert_eq!(KeyCode::new(0x1234).hid(), 0);
    }

    #[test]
    fn json_shape_is_tagged() {
        let ev = InputEvent::PointerButton {
            button: MouseButton::Right,
            pressed: true,
        };
        let json = serde_json::to_string(&ev).unwrap();
        assert!(json.contains("\"type\":\"pointer_button\""));
        let back: InputEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(back, ev);
    }

    #[test]
    fn validation_catches_out_of_range() {
        let ev = InputEvent::PointerMove {
            x: 1.5,
            y: 0.5,
            absolute: true,
            display: 0,
        };
        assert!(ev.validate().is_err());

        let ev = InputEvent::Touch {
            id: 0,
            phase: TouchPhase::Move,
            x: 0.2,
            y: 0.2,
            pressure: 1.4,
        };
        assert!(ev.validate().is_err());

        let ev = InputEvent::Gamepad {
            index: 9,
            state: GamepadState::default(),
        };
        assert!(ev.validate().is_err());
    }

    #[test]
    fn valid_events_pass() {
        let events = vec![
            InputEvent::Key {
                code: KeyCode::new(0x04),
                pressed: true,
                modifiers: 2,
            },
            InputEvent::Text {
                text: "hello 世界".into(),
            },
            InputEvent::PointerMove {
                x: 0.5,
                y: 0.5,
                absolute: true,
                display: 1,
            },
            InputEvent::Wheel {
                delta_x: 0,
                delta_y: -120,
            },
            InputEvent::Gamepad {
                index: 0,
                state: GamepadState {
                    buttons: gamepad_buttons::A,
                    axes: [0; 6],
                },
            },
            InputEvent::ReleaseAll,
        ];
        for ev in events {
            ev.validate().unwrap();
        }
    }

    #[test]
    fn gamepad_state_is_compact_json() {
        let state = GamepadState {
            buttons: gamepad_buttons::A | gamepad_buttons::START,
            axes: [1, 2, 3, 4, 5, 6],
        };
        let json = serde_json::to_string(&state).unwrap();
        assert!(json.len() < 200);
        assert_eq!(serde_json::from_str::<GamepadState>(&json).unwrap(), state);
    }
}
