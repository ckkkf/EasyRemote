//! 手柄映射（P7-T5）。
//!
//! 输入侧（`er-proto::input::GamepadState`）用紧凑位掩码；协议侧（moonlight-common-c）
//! 用的是另一套 `*_FLAG` 常量。这里做**唯一一处**映射，别处不要再写第二份。
//!
//! 手柄是「状态」而不是「事件」：每次变化都把完整状态发过去，天然幂等，
//! 丢一个包也不会让某个键卡住。

use crate::{LiSendControllerEvent, LiSendMultiControllerEvent};
use er_proto::input::{gamepad_buttons, GamepadState};

/// moonlight-common-c 的按键位（`Limelight.h` 的 `*_FLAG`）。
pub mod flags {
    pub const A: i32 = 0x1000;
    pub const B: i32 = 0x2000;
    pub const X: i32 = 0x4000;
    pub const Y: i32 = 0x8000;
    pub const UP: i32 = 0x0001;
    pub const DOWN: i32 = 0x0002;
    pub const LEFT: i32 = 0x0004;
    pub const RIGHT: i32 = 0x0008;
    pub const LB: i32 = 0x0100;
    pub const RB: i32 = 0x0200;
    pub const PLAY: i32 = 0x0010;
    pub const BACK: i32 = 0x0020;
    pub const LS_CLK: i32 = 0x0040;
    pub const RS_CLK: i32 = 0x0080;
    pub const SPECIAL: i32 = 0x0400;
}

/// 一次控制器上报的完整状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ControllerReport {
    pub button_flags: i32,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub left_stick_x: i16,
    pub left_stick_y: i16,
    pub right_stick_x: i16,
    pub right_stick_y: i16,
}

/// 把我们的位掩码翻成协议侧的按键位。
pub fn button_flags(buttons: u32) -> i32 {
    let mut out = 0;
    let table = [
        (gamepad_buttons::A, flags::A),
        (gamepad_buttons::B, flags::B),
        (gamepad_buttons::X, flags::X),
        (gamepad_buttons::Y, flags::Y),
        (gamepad_buttons::DPAD_UP, flags::UP),
        (gamepad_buttons::DPAD_DOWN, flags::DOWN),
        (gamepad_buttons::DPAD_LEFT, flags::LEFT),
        (gamepad_buttons::DPAD_RIGHT, flags::RIGHT),
        (gamepad_buttons::LB, flags::LB),
        (gamepad_buttons::RB, flags::RB),
        (gamepad_buttons::START, flags::PLAY),
        (gamepad_buttons::BACK, flags::BACK),
        (gamepad_buttons::LEFT_STICK, flags::LS_CLK),
        (gamepad_buttons::RIGHT_STICK, flags::RS_CLK),
        (gamepad_buttons::GUIDE, flags::SPECIAL),
    ];
    for (ours, theirs) in table {
        if buttons & ours != 0 {
            out |= theirs;
        }
    }
    out
}

/// 扳机轴（-32768..=32767）→ 协议的无符号字节。
pub fn trigger_axis(value: i16) -> u8 {
    // 257 = 65535 / 255，保证满量程映射到 0..=255。
    let shifted = i32::from(value) + 32_768;
    ((shifted / 257).clamp(0, 255)) as u8
}

/// 完整状态映射。
pub fn report(state: &GamepadState) -> ControllerReport {
    ControllerReport {
        button_flags: button_flags(state.buttons),
        left_trigger: trigger_axis(state.axes[4]),
        right_trigger: trigger_axis(state.axes[5]),
        left_stick_x: state.axes[0],
        left_stick_y: state.axes[1],
        right_stick_x: state.axes[2],
        right_stick_y: state.axes[3],
    }
}

/// 发给协议库（1 号手柄）。
pub fn send(state: &GamepadState) -> i32 {
    let report = report(state);
    unsafe {
        LiSendControllerEvent(
            report.button_flags,
            report.left_trigger,
            report.right_trigger,
            report.left_stick_x,
            report.left_stick_y,
            report.right_stick_x,
            report.right_stick_y,
        )
    }
}

/// 发给协议库（多手柄，`index` 从 0 开始）。
pub fn send_multi(index: u8, active_mask: u16, state: &GamepadState) -> i32 {
    let report = report(state);
    unsafe {
        LiSendMultiControllerEvent(
            index,
            active_mask,
            report.button_flags,
            report.left_trigger,
            report.right_trigger,
            report.left_stick_x,
            report.left_stick_y,
            report.right_stick_x,
            report.right_stick_y,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_button_maps_to_its_protocol_flag() {
        let cases = [
            (gamepad_buttons::A, flags::A),
            (gamepad_buttons::B, flags::B),
            (gamepad_buttons::X, flags::X),
            (gamepad_buttons::Y, flags::Y),
            (gamepad_buttons::DPAD_UP, flags::UP),
            (gamepad_buttons::DPAD_DOWN, flags::DOWN),
            (gamepad_buttons::DPAD_LEFT, flags::LEFT),
            (gamepad_buttons::DPAD_RIGHT, flags::RIGHT),
            (gamepad_buttons::LB, flags::LB),
            (gamepad_buttons::RB, flags::RB),
            (gamepad_buttons::START, flags::PLAY),
            (gamepad_buttons::BACK, flags::BACK),
            (gamepad_buttons::LEFT_STICK, flags::LS_CLK),
            (gamepad_buttons::RIGHT_STICK, flags::RS_CLK),
            (gamepad_buttons::GUIDE, flags::SPECIAL),
        ];
        for (ours, theirs) in cases {
            assert_eq!(button_flags(ours), theirs, "button bit {ours:#x}");
        }
    }

    #[test]
    fn combined_buttons_are_ored_together() {
        let combo = gamepad_buttons::A | gamepad_buttons::RB;
        assert_eq!(button_flags(combo), flags::A | flags::RB);
        assert_eq!(button_flags(0), 0);
    }

    #[test]
    fn trigger_axes_cover_the_full_range() {
        assert_eq!(trigger_axis(-32_768), 0);
        assert_eq!(trigger_axis(32_767), 255);
        assert_eq!(trigger_axis(0), 127);
    }

    #[test]
    fn sticks_are_passed_through_unchanged() {
        let state = GamepadState {
            buttons: 0,
            axes: [-32_768, 32_767, -1, 1, -32_768, 32_767],
        };
        let report = report(&state);
        assert_eq!(report.left_stick_x, -32_768);
        assert_eq!(report.left_stick_y, 32_767);
        assert_eq!(report.right_stick_x, -1);
        assert_eq!(report.right_stick_y, 1);
        assert_eq!(report.left_trigger, 0);
        assert_eq!(report.right_trigger, 255);
    }
}
