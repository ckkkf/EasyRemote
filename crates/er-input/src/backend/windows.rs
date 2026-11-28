//! Windows input injection through SendInput (user32).
//!
//! The user32 bindings are declared by hand so the crate needs no windows-sys
//! dependency; the structures follow the documented INPUT / MOUSEINPUT /
//! KEYBDINPUT layout for the target ABI.
//!
//! Status: this backend is compiled only on Windows and was not executed on the
//! development machine (macOS). Its behaviour is therefore unverified:
//!
//! * per-monitor DPI awareness is not queried (GetDpiForMonitor lives in
//!   shcore.dll); display scale factors are reported as 1.0, so a
//!   DPI-unaware host may see the cursor land at the wrong pixel on a scaled
//!   monitor. The session layer should call SetProcessDpiAwarenessContext
//!   before creating the poster;
//! * side mouse buttons map to XBUTTON1 / XBUTTON2, which is what Windows
//!   reports for Back / Forward.
//!
//! Absolute coordinates use MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK and
//! the 0..65535 normalisation over the whole virtual desktop, so negative
//! origins (monitors left of or above the primary) work.

use crate::geometry::{DisplayGeometry, DisplayLayout};
use crate::injector::{EventPoster, PlatformEvent};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_proto::input::MouseButton;

const INPUT_MOUSE: u32 = 0;
const INPUT_KEYBOARD: u32 = 1;

const MOUSEEVENTF_MOVE: u32 = 0x0001;
const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
const MOUSEEVENTF_LEFTUP: u32 = 0x0004;
const MOUSEEVENTF_RIGHTDOWN: u32 = 0x0008;
const MOUSEEVENTF_RIGHTUP: u32 = 0x0010;
const MOUSEEVENTF_MIDDLEDOWN: u32 = 0x0020;
const MOUSEEVENTF_MIDDLEUP: u32 = 0x0040;
const MOUSEEVENTF_XDOWN: u32 = 0x0080;
const MOUSEEVENTF_XUP: u32 = 0x0100;
const MOUSEEVENTF_WHEEL: u32 = 0x0800;
const MOUSEEVENTF_HWHEEL: u32 = 0x1000;
const MOUSEEVENTF_ABSOLUTE: u32 = 0x8000;
const MOUSEEVENTF_VIRTUALDESK: u32 = 0x4000;

const KEYEVENTF_EXTENDEDKEY: u32 = 0x0001;
const KEYEVENTF_KEYUP: u32 = 0x0002;
const KEYEVENTF_UNICODE: u32 = 0x0004;

const SM_XVIRTUALSCREEN: i32 = 76;
const SM_YVIRTUALSCREEN: i32 = 77;
const SM_CXVIRTUALSCREEN: i32 = 78;
const SM_CYVIRTUALSCREEN: i32 = 79;
const SM_CXSCREEN: i32 = 0;
const SM_CYSCREEN: i32 = 1;

const WHEEL_DELTA: i32 = 120;
const XBUTTON1: u32 = 1;
const XBUTTON2: u32 = 2;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct MouseInput {
    dx: i32,
    dy: i32,
    mouse_data: u32,
    flags: u32,
    time: u32,
    extra_info: usize,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct KeyboardInput {
    vk: u16,
    scan: u16,
    flags: u32,
    time: u32,
    extra_info: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
union InputUnion {
    mouse: MouseInput,
    keyboard: KeyboardInput,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Input {
    kind: u32,
    data: InputUnion,
}

impl Input {
    fn mouse(input: MouseInput) -> Self {
        Self {
            kind: INPUT_MOUSE,
            data: InputUnion { mouse: input },
        }
    }

    fn keyboard(input: KeyboardInput) -> Self {
        Self {
            kind: INPUT_KEYBOARD,
            data: InputUnion { keyboard: input },
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MonitorInfoEx {
    size: u32,
    monitor: Rect,
    work: Rect,
    flags: u32,
    device: [u16; 32],
}

const MONITORINFOF_PRIMARY: u32 = 1;

#[link(name = "user32")]
extern "system" {
    fn SendInput(count: u32, inputs: *const Input, size: i32) -> u32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn GetCursorPos(point: *mut Point) -> i32;
    fn EnumDisplayMonitors(
        hdc: isize,
        clip: *const Rect,
        callback: extern "system" fn(isize, isize, *mut Rect, isize) -> i32,
        data: isize,
    ) -> i32;
    fn GetMonitorInfoW(monitor: isize, info: *mut MonitorInfoEx) -> i32;
}

fn virtual_screen() -> (i32, i32, i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

extern "system" fn monitor_callback(
    monitor: isize,
    _hdc: isize,
    _clip: *mut Rect,
    data: isize,
) -> i32 {
    // SAFETY: data points to a Vec<DisplayGeometry> owned by the caller.
    let displays = unsafe { &mut *(data as *mut Vec<DisplayGeometry>) };
    let mut info = MonitorInfoEx {
        size: std::mem::size_of::<MonitorInfoEx>() as u32,
        monitor: Rect::default(),
        work: Rect::default(),
        flags: 0,
        device: [0; 32],
    };
    let ok = unsafe { GetMonitorInfoW(monitor, &mut info) };
    if ok == 0 {
        return 1; // continue enumeration
    }
    let width = (info.monitor.right - info.monitor.left).max(1) as f64;
    let height = (info.monitor.bottom - info.monitor.top).max(1) as f64;
    let primary = info.flags & MONITORINFOF_PRIMARY != 0;
    // 0 marks the primary monitor; the rest are re-indexed after enumeration.
    let index = if primary { 0 } else { 255 };
    displays.push(DisplayGeometry::new(
        index,
        monitor as u32,
        info.monitor.left as f64,
        info.monitor.top as f64,
        width,
        height,
        1.0,
    ));
    1
}

/// Enumerate monitors with EnumDisplayMonitors.
pub fn display_layout() -> DisplayLayout {
    let mut displays: Vec<DisplayGeometry> = Vec::new();
    let data = &mut displays as *mut Vec<DisplayGeometry> as isize;
    let ok = unsafe { EnumDisplayMonitors(0, std::ptr::null(), monitor_callback, data) };
    if ok == 0 || displays.is_empty() {
        let (x, y, width, height) = virtual_screen();
        if width <= 0 || height <= 0 {
            return DisplayLayout::default();
        }
        let main_width = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(1) as f64;
        let main_height = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(1) as f64;
        return DisplayLayout::new(vec![DisplayGeometry::new(
            0,
            1,
            x as f64,
            y as f64,
            main_width,
            main_height,
            1.0,
        )]);
    }
    // Primary first, then the enumeration order; assign stable ordinals.
    displays.sort_by_key(|display| display.index);
    for (index, display) in displays.iter_mut().enumerate() {
        display.index = index as u8;
    }
    DisplayLayout::new(displays)
}

/// SendInput needs no explicit permission on Windows: a normal user session
/// may inject into its own desktop.
pub fn has_permission() -> bool {
    true
}

/// Windows has no permission prompt for SendInput.
pub fn request_permission() -> bool {
    true
}

fn is_extended_vk(vk: u16) -> bool {
    matches!(
        vk,
        0x21 | 0x22 | 0x23 | 0x24 | 0x25 | 0x26 | 0x27 | 0x28 | // PgUp/PgDn/End/Home/arrows
        0x2D | 0x2E | // Insert/Delete
        0x2C | // Print Screen
        0x90 | // Num Lock
        0x6F | // Numpad /
        0xA3 | 0xA5 | // Right Control / Right Alt
        0x5B | 0x5C // Left / Right Windows
    )
}

/// SendInput event poster.
pub struct WindowsPoster {
    layout: DisplayLayout,
    buttons_down: Vec<MouseButton>,
}

impl WindowsPoster {
    pub fn new_with_layout(layout: DisplayLayout) -> Result<Self> {
        let layout = if layout.is_empty() {
            display_layout()
        } else {
            layout
        };
        Ok(Self {
            layout,
            buttons_down: Vec::new(),
        })
    }

    pub fn new() -> Result<Self> {
        Self::new_with_layout(DisplayLayout::default())
    }

    pub fn layout(&self) -> &DisplayLayout {
        &self.layout
    }

    fn send(&self, inputs: &[Input]) -> Result<()> {
        let sent = unsafe {
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<Input>() as i32,
            )
        };
        if sent == inputs.len() as u32 {
            Ok(())
        } else {
            // SendInput returns 0 when the desktop is locked or the input
            // desktop rejects the event.
            Err(EasyRemoteError::new(
                ErrorCode::InputInjectionFailed,
                "SendInput rejected the event (desktop locked?)",
            ))
        }
    }

    fn absolute_move(&self, x: f64, y: f64) -> Result<()> {
        let (vx, vy, vw, vh) = virtual_screen();
        if vw <= 0 || vh <= 0 {
            return Err(EasyRemoteError::new(
                ErrorCode::InputInjectionFailed,
                "the virtual desktop has no extent",
            ));
        }
        let fx = ((x - vx as f64) / vw as f64).clamp(0.0, 1.0);
        let fy = ((y - vy as f64) / vh as f64).clamp(0.0, 1.0);
        // The absolute range is 0..=65535 over the virtual desktop; the +0.5
        // rounds to the nearest pixel instead of truncating.
        let dx = (fx * 65535.0).round() as i32;
        let dy = (fy * 65535.0).round() as i32;
        self.send(&[Input::mouse(MouseInput {
            dx,
            dy,
            mouse_data: 0,
            flags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            time: 0,
            extra_info: 0,
        })])
    }

    fn relative_move(&self, dx: f64, dy: f64) -> Result<()> {
        self.send(&[Input::mouse(MouseInput {
            dx: dx.round() as i32,
            dy: dy.round() as i32,
            mouse_data: 0,
            flags: MOUSEEVENTF_MOVE,
            time: 0,
            extra_info: 0,
        })])
    }

    fn button(&mut self, button: MouseButton, pressed: bool) -> Result<()> {
        let (flags, data) = match (button, pressed) {
            (MouseButton::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
            (MouseButton::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
            (MouseButton::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
            (MouseButton::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
            (MouseButton::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
            (MouseButton::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
            (MouseButton::Back, true) => (MOUSEEVENTF_XDOWN, XBUTTON1),
            (MouseButton::Back, false) => (MOUSEEVENTF_XUP, XBUTTON1),
            (MouseButton::Forward, true) => (MOUSEEVENTF_XDOWN, XBUTTON2),
            (MouseButton::Forward, false) => (MOUSEEVENTF_XUP, XBUTTON2),
        };
        self.send(&[Input::mouse(MouseInput {
            dx: 0,
            dy: 0,
            mouse_data: data,
            flags,
            time: 0,
            extra_info: 0,
        })])?;
        if pressed {
            if !self.buttons_down.contains(&button) {
                self.buttons_down.push(button);
            }
        } else {
            self.buttons_down.retain(|existing| *existing != button);
        }
        Ok(())
    }

    fn wheel(&self, delta_x: i32, delta_y: i32) -> Result<()> {
        let mut inputs = Vec::with_capacity(2);
        if delta_y != 0 {
            inputs.push(Input::mouse(MouseInput {
                dx: 0,
                dy: 0,
                mouse_data: (delta_y * WHEEL_DELTA) as u32,
                flags: MOUSEEVENTF_WHEEL,
                time: 0,
                extra_info: 0,
            }));
        }
        if delta_x != 0 {
            inputs.push(Input::mouse(MouseInput {
                dx: 0,
                dy: 0,
                mouse_data: (delta_x * WHEEL_DELTA) as u32,
                flags: MOUSEEVENTF_HWHEEL,
                time: 0,
                extra_info: 0,
            }));
        }
        if inputs.is_empty() {
            return Ok(());
        }
        self.send(&inputs)
    }

    fn key(&mut self, vk: u16, pressed: bool) -> Result<()> {
        let mut flags = 0;
        if !pressed {
            flags |= KEYEVENTF_KEYUP;
        }
        if is_extended_vk(vk) {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        self.send(&[Input::keyboard(KeyboardInput {
            vk,
            scan: 0,
            flags,
            time: 0,
            extra_info: 0,
        })])
    }

    fn text(&self, text: &str) -> Result<()> {
        let units: Vec<u16> = text.encode_utf16().collect();
        if units.is_empty() {
            return Ok(());
        }
        let mut inputs = Vec::with_capacity(units.len() * 2);
        for unit in &units {
            inputs.push(Input::keyboard(KeyboardInput {
                vk: 0,
                scan: *unit,
                flags: KEYEVENTF_UNICODE,
                time: 0,
                extra_info: 0,
            }));
            inputs.push(Input::keyboard(KeyboardInput {
                vk: 0,
                scan: *unit,
                flags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                time: 0,
                extra_info: 0,
            }));
        }
        self.send(&inputs)
    }
}

/// Modifier virtual keys released at session end.
const MODIFIER_VKS: [u16; 8] = [0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0x5B, 0x5C];

impl EventPoster for WindowsPoster {
    fn post(&mut self, event: PlatformEvent) -> Result<()> {
        match event {
            PlatformEvent::MouseMove { x, y } => self.absolute_move(x, y),
            PlatformEvent::MouseMoveRelative { dx, dy } => self.relative_move(dx, dy),
            PlatformEvent::MouseButton { button, pressed } => self.button(button, pressed),
            PlatformEvent::Wheel { delta_x, delta_y } => self.wheel(delta_x, delta_y),
            PlatformEvent::Key { code, pressed, .. } => self.key(code, pressed),
            PlatformEvent::Text { text } => self.text(&text),
        }
    }

    fn release_modifiers(&mut self) -> Result<()> {
        let mut first_error: Option<EasyRemoteError> = None;
        for vk in MODIFIER_VKS {
            if let Err(err) = self.key(vk, false) {
                first_error.get_or_insert(err);
            }
        }
        match first_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    fn backend_name(&self) -> &'static str {
        "sendinput"
    }
}

impl std::fmt::Debug for WindowsPoster {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowsPoster")
            .field("displays", &self.layout.len())
            .field("buttons_down", &self.buttons_down)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extended_keys_cover_navigation_and_right_hand_modifiers() {
        assert!(is_extended_vk(0x25)); // Left
        assert!(is_extended_vk(0x27)); // Right
        assert!(is_extended_vk(0xA3)); // Right Control
        assert!(!is_extended_vk(0x41)); // A
        assert!(!is_extended_vk(0xA0)); // Left Shift
    }

    #[test]
    fn input_struct_has_the_union_layout() {
        // INPUT is a tag plus the larger of MOUSEINPUT and KEYBDINPUT, so it
        // must be at least as large as either member (and word aligned).
        assert!(std::mem::size_of::<Input>() >= std::mem::size_of::<MouseInput>());
        assert!(std::mem::size_of::<Input>() >= std::mem::size_of::<KeyboardInput>());
        assert_eq!(
            std::mem::size_of::<Input>() % std::mem::align_of::<usize>(),
            0
        );
    }
}
