//! HID usage codes to native key codes.
//!
//! The wire protocol uses USB HID usage ids (page 0x07) because they are the
//! only layout-neutral key identifiers shared by every platform. Injection
//! needs the native code: macOS virtual key codes, Windows virtual-key codes
//! and Linux evdev key codes. All three tables are compiled into every build
//! so they can be unit tested on any host; only the table for the current
//! platform is used by the injector.
//!
//! Coverage: letters A-Z, digits 0-9, punctuation, function keys F1-F24,
//! navigation keys, keypad, and the eight modifier keys. Keys without a native
//! equivalent on a platform (for example NumLock on macOS) return None and are
//! reported as ER-8003 by the session instead of being injected as something
//! else.

use er_proto::input::modifiers;

/// macOS modifier flags (CGEventFlags) for the protocol modifier mask.
pub const MACOS_FLAG_SHIFT: u64 = 0x0002_0000;
pub const MACOS_FLAG_CONTROL: u64 = 0x0004_0000;
pub const MACOS_FLAG_OPTION: u64 = 0x0008_0000;
pub const MACOS_FLAG_COMMAND: u64 = 0x0010_0000;

/// Native key code for the current platform.
#[cfg(target_os = "macos")]
pub fn keycode(hid: u8) -> Option<u16> {
    macos_keycode(hid)
}

#[cfg(target_os = "windows")]
pub fn keycode(hid: u8) -> Option<u16> {
    windows_vk(hid)
}

#[cfg(target_os = "linux")]
pub fn keycode(hid: u8) -> Option<u16> {
    linux_keycode(hid)
}

/// macOS virtual key code (kVK_*) for an HID usage.
///
/// 按 HID usage 的区段分派到各自的表：这张表有一百多项，混在一个 match 里
/// 既超长、又看不出「我们到底覆盖了哪些区段」。分派区间本身就是文档。
pub fn macos_keycode(hid: u8) -> Option<u16> {
    match hid {
        0x04..=0x27 => macos_alnum(hid),
        0x28..=0x39 => macos_editing_and_punctuation(hid),
        0x3a..=0x45 => macos_function_keys(hid),
        0x49..=0x52 => macos_navigation(hid),
        0x54..=0x67 => macos_keypad(hid),
        0x68..=0x6f => macos_f13_to_f20(hid),
        0xe0..=0xe7 => macos_modifiers(hid),
        _ => None,
    }
}

/// 字母 A..Z（0x04..=0x1d）与数字 1..0（0x1e..=0x27）。
fn macos_alnum(hid: u8) -> Option<u16> {
    let code = match hid {
        0x04 => 0x00, // A
        0x05 => 0x0b, // B
        0x06 => 0x08, // C
        0x07 => 0x02, // D
        0x08 => 0x0e, // E
        0x09 => 0x03, // F
        0x0a => 0x05, // G
        0x0b => 0x04, // H
        0x0c => 0x22, // I
        0x0d => 0x26, // J
        0x0e => 0x28, // K
        0x0f => 0x25, // L
        0x10 => 0x2e, // M
        0x11 => 0x2d, // N
        0x12 => 0x1f, // O
        0x13 => 0x23, // P
        0x14 => 0x0c, // Q
        0x15 => 0x0f, // R
        0x16 => 0x01, // S
        0x17 => 0x11, // T
        0x18 => 0x20, // U
        0x19 => 0x09, // V
        0x1a => 0x0d, // W
        0x1b => 0x07, // X
        0x1c => 0x10, // Y
        0x1d => 0x06, // Z
        0x1e => 0x12,
        0x1f => 0x13,
        0x20 => 0x14,
        0x21 => 0x15,
        0x22 => 0x17,
        0x23 => 0x16,
        0x24 => 0x1a,
        0x25 => 0x1c,
        0x26 => 0x19,
        0x27 => 0x1d,
        _ => return None,
    };
    Some(code)
}

/// 编辑键（Return/Escape/Backspace/Tab/Space）与符号键。
fn macos_editing_and_punctuation(hid: u8) -> Option<u16> {
    let code = match hid {
        0x28 => 0x24, // Return
        0x29 => 0x35, // Escape
        0x2a => 0x33, // Backspace
        0x2b => 0x30, // Tab
        0x2c => 0x31, // Space
        0x2d => 0x1b, // -
        0x2e => 0x18, // =
        0x2f => 0x21, // [
        0x30 => 0x1e, // ]
        0x31 => 0x2a, // backslash
        0x33 => 0x29, // ;
        0x34 => 0x27, // '
        0x35 => 0x32, // backtick
        0x36 => 0x2b, // ,
        0x37 => 0x2f, // .
        0x38 => 0x2c, // /
        0x39 => 0x39, // Caps Lock
        // 0x32（ISO 反斜杠）在 ANSI 键盘上没有对应键。
        _ => return None,
    };
    Some(code)
}

/// F1..F12（0x3a..=0x45）。
fn macos_function_keys(hid: u8) -> Option<u16> {
    let code = match hid {
        0x3a => 0x7a,
        0x3b => 0x78,
        0x3c => 0x63,
        0x3d => 0x76,
        0x3e => 0x60,
        0x3f => 0x61,
        0x40 => 0x62,
        0x41 => 0x64,
        0x42 => 0x65,
        0x43 => 0x6d,
        0x44 => 0x67,
        0x45 => 0x6f,
        _ => return None,
    };
    Some(code)
}

/// 方向与翻页键（0x49..=0x52）。
fn macos_navigation(hid: u8) -> Option<u16> {
    let code = match hid {
        0x49 => 0x72, // Insert -> Help
        0x4a => 0x73, // Home
        0x4b => 0x74, // Page Up
        0x4c => 0x75, // Delete -> forward delete
        0x4d => 0x77, // End
        0x4e => 0x79, // Page Down
        0x4f => 0x7c, // Right
        0x50 => 0x7b, // Left
        0x51 => 0x7d, // Down
        0x52 => 0x7e, // Up
        _ => return None,
    };
    Some(code)
}

/// 小键盘（0x54..=0x63）与应用键/电源/KP =（0x65..=0x67）。
fn macos_keypad(hid: u8) -> Option<u16> {
    let code = match hid {
        0x54 => 0x4b, // KP /
        0x55 => 0x43, // KP *
        0x56 => 0x4e, // KP -
        0x57 => 0x45, // KP +
        0x58 => 0x4c, // KP Enter
        0x59 => 0x53,
        0x5a => 0x54,
        0x5b => 0x55,
        0x5c => 0x56,
        0x5d => 0x57,
        0x5e => 0x58,
        0x5f => 0x59,
        0x60 => 0x5b,
        0x61 => 0x5c,
        0x62 => 0x52,
        0x63 => 0x41, // KP .
        0x65 => 0x6e, // Application -> contextual menu
        0x66 => 0x7f, // Power
        0x67 => 0x51, // KP =
        _ => return None,
    };
    Some(code)
}

/// F13..F20（0x68..=0x6f）。
fn macos_f13_to_f20(hid: u8) -> Option<u16> {
    let code = match hid {
        0x68 => 0x69,
        0x69 => 0x6b,
        0x6a => 0x71,
        0x6b => 0x6a,
        0x6c => 0x40,
        0x6d => 0x4f,
        0x6e => 0x50,
        0x6f => 0x5a,
        _ => return None,
    };
    Some(code)
}

/// 修饰键（0xe0..=0xe7）：左右各一份 Control/Shift/Option/Command。
fn macos_modifiers(hid: u8) -> Option<u16> {
    let code = match hid {
        0xe0 => 0x3b, // Left Control
        0xe1 => 0x38, // Left Shift
        0xe2 => 0x3a, // Left Option
        0xe3 => 0x37, // Left Command
        0xe4 => 0x3e, // Right Control
        0xe5 => 0x3c, // Right Shift
        0xe6 => 0x3d, // Right Option
        0xe7 => 0x36, // Right Command
        _ => return None,
    };
    Some(code)
}

/// Windows virtual-key code for an HID usage.
pub fn windows_vk(hid: u8) -> Option<u16> {
    let code = match hid {
        0x04..=0x1d => 0x41 + (hid - 0x04) as u16, // A..Z
        0x1e..=0x26 => 0x31 + (hid - 0x1e) as u16, // 1..9
        0x27 => 0x30,                              // 0
        0x28 => 0x0d,                              // Return
        0x29 => 0x1b,                              // Escape
        0x2a => 0x08,                              // Backspace
        0x2b => 0x09,                              // Tab
        0x2c => 0x20,                              // Space
        0x2d => 0xbd,                              // OEM minus
        0x2e => 0xbb,                              // OEM plus
        0x2f => 0xdb,                              // [
        0x30 => 0xdd,                              // ]
        0x31 => 0xdc,                              // \
        0x33 => 0xba,                              // ;
        0x34 => 0xde,                              // '
        0x35 => 0xc0,                              // `
        0x36 => 0xbc,                              // ,
        0x37 => 0xbe,                              // .
        0x38 => 0xbf,                              // /
        0x39 => 0x14,                              // Caps Lock
        0x3a..=0x44 => 0x70 + (hid - 0x3a) as u16, // F1..F11
        0x45 => 0x7b,                              // F12
        0x46 => 0x2c,                              // Print Screen
        0x47 => 0x91,                              // Scroll Lock
        0x48 => 0x13,                              // Pause
        0x49 => 0x2d,                              // Insert
        0x4a => 0x24,                              // Home
        0x4b => 0x21,                              // Page Up
        0x4c => 0x2e,                              // Delete
        0x4d => 0x23,                              // End
        0x4e => 0x22,                              // Page Down
        0x4f => 0x27,                              // Right
        0x50 => 0x25,                              // Left
        0x51 => 0x28,                              // Down
        0x52 => 0x26,                              // Up
        0x53 => 0x90,                              // Num Lock
        0x54 => 0x6f,                              // KP /
        0x55 => 0x6a,                              // KP *
        0x56 => 0x6d,                              // KP -
        0x57 => 0x6b,                              // KP +
        0x58 => 0x0d,                              // KP Enter (VK_RETURN)
        0x59..=0x61 => 0x60 + (hid - 0x59) as u16, // KP1..KP9
        0x62 => 0x60,                              // KP0
        0x63 => 0x6e,                              // KP .
        0x65 => 0x5d,                              // Application
        0x67 => 0x0d,                              // KP = shares Return
        0x68..=0x73 => 0x7c + (hid - 0x68) as u16, // F13..F24
        0xe0 => 0xa2,                              // Left Control
        0xe1 => 0xa0,                              // Left Shift
        0xe2 => 0xa4,                              // Left Alt
        0xe3 => 0x5b,                              // Left Windows
        0xe4 => 0xa3,                              // Right Control
        0xe5 => 0xa1,                              // Right Shift
        0xe6 => 0xa5,                              // Right Alt
        0xe7 => 0x5c,                              // Right Windows
        _ => return None,
    };
    Some(code)
}

/// Linux evdev key code for an HID usage.
///
/// 与 macOS 那张表同构：按区段分派，区段本身说明覆盖范围。
pub fn linux_keycode(hid: u8) -> Option<u16> {
    match hid {
        0x04..=0x27 => linux_alnum(hid),
        0x28..=0x39 => linux_editing_and_punctuation(hid),
        0x3a..=0x53 => linux_function_and_navigation(hid),
        0x54..=0x67 => linux_keypad(hid),
        0x68..=0x6f => linux_f13_to_f20(hid),
        0xe0..=0xe7 => linux_modifiers(hid),
        _ => None,
    }
}

fn linux_alnum(hid: u8) -> Option<u16> {
    let code = match hid {
        0x04 => 30, // A
        0x05 => 48, // B
        0x06 => 46, // C
        0x07 => 32, // D
        0x08 => 18, // E
        0x09 => 33, // F
        0x0a => 34, // G
        0x0b => 35, // H
        0x0c => 23, // I
        0x0d => 36, // J
        0x0e => 37, // K
        0x0f => 38, // L
        0x10 => 50, // M
        0x11 => 49, // N
        0x12 => 24, // O
        0x13 => 25, // P
        0x14 => 16, // Q
        0x15 => 19, // R
        0x16 => 31, // S
        0x17 => 20, // T
        0x18 => 22, // U
        0x19 => 47, // V
        0x1a => 17, // W
        0x1b => 45, // X
        0x1c => 21, // Y
        0x1d => 44, // Z
        0x1e => 2,
        0x1f => 3,
        0x20 => 4,
        0x21 => 5,
        0x22 => 6,
        0x23 => 7,
        0x24 => 8,
        0x25 => 9,
        0x26 => 10,
        0x27 => 11,
        _ => return None,
    };
    Some(code)
}

fn linux_editing_and_punctuation(hid: u8) -> Option<u16> {
    let code = match hid {
        0x28 => 28, // Enter
        0x29 => 1,  // Escape
        0x2a => 14, // Backspace
        0x2b => 15, // Tab
        0x2c => 57, // Space
        0x2d => 12, // -
        0x2e => 13, // =
        0x2f => 26, // [
        0x30 => 27, // ]
        0x31 => 43, // backslash
        0x33 => 39, // ;
        0x34 => 40, // '
        0x35 => 41, // backtick
        0x36 => 51, // ,
        0x37 => 52, // .
        0x38 => 53, // /
        0x39 => 58, // Caps Lock
        // 0x32（ISO 反斜杠）在 ANSI 键盘上没有对应键。
        _ => return None,
    };
    Some(code)
}

/// F1..F12 与方向/翻页/编辑键（0x3a..=0x53）。
fn linux_function_and_navigation(hid: u8) -> Option<u16> {
    let code = match hid {
        0x3a..=0x44 => 59 + (hid - 0x3a) as u16, // F1..F11
        0x45 => 88,                              // F12
        0x46 => 99,                              // Print Screen (SysRq)
        0x47 => 70,                              // Scroll Lock
        0x48 => 119,                             // Pause
        0x49 => 110,                             // Insert
        0x4a => 102,                             // Home
        0x4b => 104,                             // Page Up
        0x4c => 111,                             // Delete
        0x4d => 107,                             // End
        0x4e => 109,                             // Page Down
        0x4f => 106,                             // Right
        0x50 => 105,                             // Left
        0x51 => 108,                             // Down
        0x52 => 103,                             // Up
        0x53 => 69,                              // Num Lock
        _ => return None,
    };
    Some(code)
}

/// 小键盘与应用键/电源/KP =（0x54..=0x67）。
fn linux_keypad(hid: u8) -> Option<u16> {
    let code = match hid {
        0x54 => 98, // KP /
        0x55 => 55, // KP *
        0x56 => 74, // KP -
        0x57 => 78, // KP +
        0x58 => 96, // KP Enter
        0x59 => 79,
        0x5a => 80,
        0x5b => 81,
        0x5c => 75,
        0x5d => 76,
        0x5e => 77,
        0x5f => 71,
        0x60 => 72,
        0x61 => 73,
        0x62 => 82,
        0x63 => 83,  // KP .
        0x65 => 127, // Application (Compose)
        0x66 => 116, // Power
        0x67 => 117, // KP =
        _ => return None,
    };
    Some(code)
}

fn linux_f13_to_f20(hid: u8) -> Option<u16> {
    let code = match hid {
        0x68 => 183, // F13
        0x69 => 184,
        0x6a => 185,
        0x6b => 186,
        0x6c => 187,
        0x6d => 188,
        0x6e => 189,
        0x6f => 190,
        _ => return None,
    };
    Some(code)
}

fn linux_modifiers(hid: u8) -> Option<u16> {
    let code = match hid {
        0xe0 => 29,  // Left Control
        0xe1 => 42,  // Left Shift
        0xe2 => 56,  // Left Alt
        0xe3 => 125, // Left Meta
        0xe4 => 97,  // Right Control
        0xe5 => 54,  // Right Shift
        0xe6 => 100, // Right Alt
        0xe7 => 126, // Right Meta
        _ => return None,
    };
    Some(code)
}

/// TRUE when the HID usage is one of the eight modifier keys.
pub fn is_modifier(hid: u8) -> bool {
    (0xe0..=0xe7).contains(&hid)
}

/// CGEventFlags value for a protocol modifier mask.
pub fn macos_flags(modifiers: u8) -> u64 {
    let mut flags = 0u64;
    if modifiers & (modifiers::LEFT_SHIFT | modifiers::RIGHT_SHIFT) != 0 {
        flags |= MACOS_FLAG_SHIFT;
    }
    if modifiers & (modifiers::LEFT_CTRL | modifiers::RIGHT_CTRL) != 0 {
        flags |= MACOS_FLAG_CONTROL;
    }
    if modifiers & (modifiers::LEFT_ALT | modifiers::RIGHT_ALT) != 0 {
        flags |= MACOS_FLAG_OPTION;
    }
    if modifiers & (modifiers::LEFT_META | modifiers::RIGHT_META) != 0 {
        flags |= MACOS_FLAG_COMMAND;
    }
    flags
}

#[cfg(test)]
mod tests {
    use super::*;

    fn letters() -> Vec<u8> {
        (0x04..=0x1d).collect()
    }

    fn digits() -> Vec<u8> {
        (0x1e..=0x27).collect()
    }

    fn function_keys() -> Vec<u8> {
        (0x3a..=0x45).collect()
    }

    fn arrows() -> Vec<u8> {
        vec![0x4f, 0x50, 0x51, 0x52]
    }

    #[test]
    fn macos_letters_are_complete_and_unique() {
        let mut seen = std::collections::HashSet::new();
        for hid in letters() {
            let code = macos_keycode(hid).expect("letter must map");
            assert!(
                seen.insert(code),
                "duplicate macOS keycode {code:#x} for {hid:#x}"
            );
        }
        assert_eq!(seen.len(), 26);
        assert_eq!(macos_keycode(0x04), Some(0x00)); // A
        assert_eq!(macos_keycode(0x1d), Some(0x06)); // Z
    }

    #[test]
    fn macos_known_codes() {
        assert_eq!(macos_keycode(0x28), Some(0x24)); // Return
        assert_eq!(macos_keycode(0x29), Some(0x35)); // Escape
        assert_eq!(macos_keycode(0x2a), Some(0x33)); // Backspace
        assert_eq!(macos_keycode(0x2b), Some(0x30)); // Tab
        assert_eq!(macos_keycode(0x2c), Some(0x31)); // Space
        assert_eq!(macos_keycode(0x50), Some(0x7b)); // Left arrow
        assert_eq!(macos_keycode(0x3a), Some(0x7a)); // F1
        assert_eq!(macos_keycode(0xe1), Some(0x38)); // Left shift
        assert_eq!(macos_keycode(0xe7), Some(0x36)); // Right command
    }

    #[test]
    fn macos_digits_map_in_keyboard_order() {
        let expected = [0x12, 0x13, 0x14, 0x15, 0x17, 0x16, 0x1a, 0x1c, 0x19, 0x1d];
        for (hid, code) in digits().into_iter().zip(expected) {
            assert_eq!(macos_keycode(hid), Some(code), "HID {hid:#x}");
        }
    }

    #[test]
    fn windows_virtual_keys() {
        assert_eq!(windows_vk(0x04), Some(0x41)); // A
        assert_eq!(windows_vk(0x1d), Some(0x5a)); // Z
        assert_eq!(windows_vk(0x1e), Some(0x31)); // 1
        assert_eq!(windows_vk(0x27), Some(0x30)); // 0
        assert_eq!(windows_vk(0x28), Some(0x0d)); // Return
        assert_eq!(windows_vk(0x29), Some(0x1b)); // Escape
        assert_eq!(windows_vk(0x3a), Some(0x70)); // F1
        assert_eq!(windows_vk(0x45), Some(0x7b)); // F12
        assert_eq!(windows_vk(0x50), Some(0x25)); // Left
        assert_eq!(windows_vk(0xe1), Some(0xa0)); // Left shift
        assert_eq!(windows_vk(0xe7), Some(0x5c)); // Right win
        assert_eq!(windows_vk(0x53), Some(0x90)); // Num lock
    }

    #[test]
    fn linux_evdev_codes() {
        assert_eq!(linux_keycode(0x04), Some(30)); // A
        assert_eq!(linux_keycode(0x1d), Some(44)); // Z
        assert_eq!(linux_keycode(0x1e), Some(2)); // 1
        assert_eq!(linux_keycode(0x27), Some(11)); // 0
        assert_eq!(linux_keycode(0x28), Some(28)); // Enter
        assert_eq!(linux_keycode(0x29), Some(1)); // Escape
        assert_eq!(linux_keycode(0x3a), Some(59)); // F1
        assert_eq!(linux_keycode(0x45), Some(88)); // F12
        assert_eq!(linux_keycode(0x50), Some(105)); // Left
        assert_eq!(linux_keycode(0xe1), Some(42)); // Left shift
        assert_eq!(linux_keycode(0xe7), Some(126)); // Right meta
    }

    #[test]
    fn every_platform_covers_the_documented_key_groups() {
        for hid in letters()
            .into_iter()
            .chain(digits())
            .chain(function_keys())
            .chain(arrows())
        {
            assert!(macos_keycode(hid).is_some(), "macOS misses {hid:#x}");
            assert!(windows_vk(hid).is_some(), "Windows misses {hid:#x}");
            assert!(linux_keycode(hid).is_some(), "Linux misses {hid:#x}");
        }
    }

    #[test]
    fn modifiers_map_on_all_platforms() {
        for hid in 0xe0..=0xe7u8 {
            assert!(is_modifier(hid));
            assert!(
                macos_keycode(hid).is_some(),
                "macOS misses modifier {hid:#x}"
            );
            assert!(
                windows_vk(hid).is_some(),
                "Windows misses modifier {hid:#x}"
            );
            assert!(
                linux_keycode(hid).is_some(),
                "Linux misses modifier {hid:#x}"
            );
        }
        assert!(!is_modifier(0x04));
    }

    #[test]
    fn unmapped_keys_return_none() {
        assert_eq!(macos_keycode(0x00), None);
        assert_eq!(macos_keycode(0x53), None); // Num Lock has no macOS equivalent
        assert_eq!(windows_vk(0x00), None);
        assert_eq!(linux_keycode(0x90), None);
    }

    #[test]
    fn macos_flags_follow_the_modifier_mask() {
        assert_eq!(macos_flags(0), 0);
        assert_eq!(macos_flags(modifiers::LEFT_SHIFT), MACOS_FLAG_SHIFT);
        assert_eq!(macos_flags(modifiers::RIGHT_SHIFT), MACOS_FLAG_SHIFT);
        assert_eq!(
            macos_flags(modifiers::LEFT_CTRL | modifiers::LEFT_META),
            MACOS_FLAG_CONTROL | MACOS_FLAG_COMMAND
        );
        assert_eq!(macos_flags(modifiers::RIGHT_ALT), MACOS_FLAG_OPTION);
    }
}

#[cfg(test)]
mod keycode_tests {
    use super::*;

    /// 这三张表是「HID usage → 平台键码」的硬编码映射，
    /// 改表最容易手滑（一个数字错了就是某个键按不出来）。
    /// 这里钉住几个有代表性的点：字母、数字、回车、功能键、修饰键、以及未知 usage。
    #[test]
    fn macos_letters_and_modifiers_are_pinned() {
        assert_eq!(macos_keycode(0x04), Some(0x00), "A");
        assert_eq!(macos_keycode(0x1d), Some(0x06), "Z");
        assert_eq!(macos_keycode(0x28), Some(0x24), "Return");
        assert_eq!(macos_keycode(0x3a), Some(0x7a), "F1");
        assert_eq!(macos_keycode(0xe0), Some(0x3b), "Left Control");
        assert_eq!(macos_keycode(0xe7), Some(0x36), "Right Command");
        assert_eq!(macos_keycode(0xff), None, "unknown usage");
    }

    #[test]
    fn windows_codes_are_pinned() {
        assert_eq!(windows_vk(0x04), Some(0x41), "A");
        assert_eq!(windows_vk(0x1d), Some(0x5a), "Z");
        assert_eq!(windows_vk(0x27), Some(0x30), "0");
        assert_eq!(windows_vk(0x28), Some(0x0d), "Return");
        assert_eq!(windows_vk(0x3a), Some(0x70), "F1");
        assert_eq!(windows_vk(0xe0), Some(0xa2), "Left Control");
        assert_eq!(windows_vk(0xff), None, "unknown usage");
    }

    #[test]
    fn linux_codes_are_pinned() {
        assert_eq!(linux_keycode(0x04), Some(30), "A");
        assert_eq!(linux_keycode(0x1d), Some(44), "Z");
        assert_eq!(linux_keycode(0x28), Some(28), "Return");
        assert_eq!(linux_keycode(0xe0), Some(29), "Left Control");
        assert_eq!(linux_keycode(0xff), None, "unknown usage");
    }
}
