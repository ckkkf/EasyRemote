//! Linux input injection through uinput and evdev events.
//!
//! A virtual input device is created on `/dev/uinput` with absolute pointer
//! axes (0..=32767), relative wheel axes, mouse buttons and the keyboard key
//! codes from [crate::mapping::linux_keycode]. Events are written as
//! `struct input_event` records followed by `SYN_REPORT`.
//!
//! Status: compiled only on Linux; not executed on the development machine
//! (macOS). Known gaps, all reported rather than hidden:
//!
//! * Unicode text injection needs a keymap; uinput can only synthesise key
//!   codes, so text events return ER-8003;
//! * display geometry is read from `/sys/class/drm` (first connected
//!   connector), because the compositor's monitor layout is not queried;
//!   absolute coordinates therefore assume a single screen until the agent
//!   supplies a layout from the display server;
//! * access to `/dev/uinput` requires root or the `uinput` group; a denied
//!   open maps to ER-8001.

use crate::geometry::{DisplayGeometry, DisplayLayout};
use crate::injector::{EventPoster, PlatformEvent};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_proto::input::MouseButton;
use std::collections::BTreeSet;
use std::ffi::c_ulong;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::io::AsRawFd;

const UINPUT_PATH: &str = "/dev/uinput";
const UINPUT_NAME: &str = "EasyRemote Virtual Input";

const UI_DEV_CREATE: c_ulong = 0x5501;
const UI_DEV_DESTROY: c_ulong = 0x5502;
const UI_SET_EVBIT: c_ulong = 0x4004_5564;
const UI_SET_KEYBIT: c_ulong = 0x4004_5565;
const UI_SET_RELBIT: c_ulong = 0x4004_5566;
const UI_SET_ABSBIT: c_ulong = 0x4004_5567;
const UI_ABS_SETUP: c_ulong = 0x401c_04b8;
const UI_DEV_SETUP: c_ulong = 0x405c_5503;

const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;
const EV_ABS: u16 = 0x03;
const SYN_REPORT: u16 = 0;
const REL_X: u16 = 0;
const REL_Y: u16 = 1;
const REL_HWHEEL: u16 = 6;
const REL_WHEEL: u16 = 8;
const ABS_X: u16 = 0;
const ABS_Y: u16 = 1;
const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;
const BTN_SIDE: u16 = 0x113;
const BTN_EXTRA: u16 = 0x114;
const ABS_MAX: i32 = 32767;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct InputId {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct UinputSetup {
    id: InputId,
    name: [u8; 80],
    ff_effects_max: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct InputAbsInfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct UinputAbsSetup {
    code: u16,
    absinfo: InputAbsInfo,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct TimeVal {
    tv_sec: i64,
    tv_usec: i64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct InputEvent {
    time: TimeVal,
    kind: u16,
    code: u16,
    value: i32,
}

extern "C" {
    fn ioctl(fd: i32, request: c_ulong, ...) -> i32;
}

fn ioctl_error(operation: &str) -> EasyRemoteError {
    EasyRemoteError::new(
        ErrorCode::InputInjectionFailed,
        format!("uinput {operation} failed"),
    )
    .with_detail(std::io::Error::last_os_error().to_string())
}

fn set_bit(fd: i32, request: c_ulong, bit: u16, operation: &str) -> Result<()> {
    let result = unsafe { ioctl(fd, request, bit as c_ulong) };
    if result < 0 {
        Err(ioctl_error(operation))
    } else {
        Ok(())
    }
}

/// Read the preferred mode of the first connected DRM connector.
fn probe_display() -> Option<(f64, f64)> {
    let entries = std::fs::read_dir("/sys/class/drm").ok()?;
    let mut best: Option<(u64, u64)> = None;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.contains('-') {
            continue;
        }
        let status = std::fs::read_to_string(entry.path().join("status")).ok()?;
        if status.trim() != "connected" {
            continue;
        }
        let modes = std::fs::read_to_string(entry.path().join("modes")).ok()?;
        let Some(mode) = modes.lines().next() else {
            continue;
        };
        let mut parts = mode.split('x');
        let width = parts.next().and_then(|value| value.parse::<u64>().ok());
        let height = parts.next().and_then(|value| value.parse::<u64>().ok());
        if let (Some(width), Some(height)) = (width, height) {
            if width >= 640 && height >= 480 {
                best = Some((width, height));
                break;
            }
        }
    }
    best.map(|(width, height)| (width as f64, height as f64))
}

/// Display layout from DRM sysfs (single connector).
pub fn display_layout() -> DisplayLayout {
    match probe_display() {
        Some((width, height)) => DisplayLayout::new(vec![DisplayGeometry::new(
            0, 0, 0.0, 0.0, width, height, 1.0,
        )]),
        None => DisplayLayout::default(),
    }
}

/// Whether `/dev/uinput` can be opened for writing.
pub fn has_permission() -> bool {
    OpenOptions::new().write(true).open(UINPUT_PATH).is_ok()
}

/// Nothing to request: the agent must grant access to /dev/uinput.
pub fn request_permission() -> bool {
    has_permission()
}

/// uinput event poster.
pub struct UinputPoster {
    file: File,
    layout: DisplayLayout,
    created: bool,
}

impl UinputPoster {
    pub fn new_with_layout(layout: DisplayLayout) -> Result<Self> {
        let file = OpenOptions::new()
            .write(true)
            .open(UINPUT_PATH)
            .map_err(|err| {
                let code = match err.kind() {
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::NotFound => {
                        ErrorCode::InputPermissionDenied
                    }
                    _ => ErrorCode::InputInjectionFailed,
                };
                EasyRemoteError::new(code, format!("cannot open {UINPUT_PATH}"))
                    .with_detail(err.to_string())
            })?;
        let fd = file.as_raw_fd();
        set_bit(fd, UI_SET_EVBIT, EV_KEY, "enable key events")?;
        set_bit(fd, UI_SET_EVBIT, EV_REL, "enable relative events")?;
        set_bit(fd, UI_SET_EVBIT, EV_ABS, "enable absolute events")?;
        set_bit(fd, UI_SET_EVBIT, EV_SYN, "enable sync events")?;

        for hid in 0x04..=0x73u16 {
            if let Some(code) = crate::mapping::linux_keycode(hid as u8) {
                set_bit(fd, UI_SET_KEYBIT, code, "enable key")?;
            }
        }
        for code in [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE, BTN_SIDE, BTN_EXTRA] {
            set_bit(fd, UI_SET_KEYBIT, code, "enable mouse button")?;
        }
        for code in [REL_X, REL_Y, REL_WHEEL, REL_HWHEEL] {
            set_bit(fd, UI_SET_RELBIT, code, "enable wheel axis")?;
        }
        for code in [ABS_X, ABS_Y] {
            set_bit(fd, UI_SET_ABSBIT, code, "enable absolute axis")?;
            let setup = UinputAbsSetup {
                code,
                absinfo: InputAbsInfo {
                    value: 0,
                    minimum: 0,
                    maximum: ABS_MAX,
                    fuzz: 0,
                    flat: 0,
                    resolution: 0,
                },
            };
            let result = unsafe { ioctl(fd, UI_ABS_SETUP, &setup as *const UinputAbsSetup) };
            if result < 0 {
                return Err(ioctl_error("configure absolute axis"));
            }
        }

        let mut setup = UinputSetup {
            id: InputId {
                bustype: 0x03,
                vendor: 0x1209,
                product: 0x0001,
                version: 1,
            },
            name: [0u8; 80],
            ff_effects_max: 0,
        };
        let name = UINPUT_NAME.as_bytes();
        let length = name.len().min(setup.name.len() - 1);
        setup.name[..length].copy_from_slice(&name[..length]);
        let result = unsafe { ioctl(fd, UI_DEV_SETUP, &setup as *const UinputSetup) };
        if result < 0 {
            return Err(ioctl_error("configure device"));
        }
        let result = unsafe { ioctl(fd, UI_DEV_CREATE) };
        if result < 0 {
            return Err(ioctl_error("create device"));
        }
        let layout = if layout.is_empty() {
            display_layout()
        } else {
            layout
        };
        Ok(Self {
            file,
            layout,
            created: true,
        })
    }

    pub fn new() -> Result<Self> {
        Self::new_with_layout(DisplayLayout::default())
    }

    pub fn layout(&self) -> &DisplayLayout {
        &self.layout
    }

    fn emit(&mut self, events: &[InputEvent]) -> Result<()> {
        let mut bytes = Vec::with_capacity(events.len() * std::mem::size_of::<InputEvent>());
        for event in events {
            let raw = unsafe {
                std::slice::from_raw_parts(
                    event as *const InputEvent as *const u8,
                    std::mem::size_of::<InputEvent>(),
                )
            };
            bytes.extend_from_slice(raw);
        }
        self.file.write_all(&bytes).map_err(|err| {
            EasyRemoteError::new(ErrorCode::InputInjectionFailed, "uinput write failed")
                .with_detail(err.to_string())
        })?;
        self.file.flush().ok();
        Ok(())
    }

    fn absolute_move(&mut self, x: f64, y: f64) -> Result<()> {
        let Some(bounds) = self.layout.bounds() else {
            return Err(EasyRemoteError::new(
                ErrorCode::InputInjectionFailed,
                "no display geometry is known",
            ));
        };
        if bounds.width <= 0.0 || bounds.height <= 0.0 {
            return Err(EasyRemoteError::new(
                ErrorCode::InputInjectionFailed,
                "display geometry is degenerate",
            ));
        }
        let nx = ((x - bounds.x) / bounds.width).clamp(0.0, 1.0);
        let ny = ((y - bounds.y) / bounds.height).clamp(0.0, 1.0);
        let abs_x = (nx * ABS_MAX as f64).round() as i32;
        let abs_y = (ny * ABS_MAX as f64).round() as i32;
        self.emit(&[
            InputEvent {
                kind: EV_ABS,
                code: ABS_X,
                value: abs_x,
                ..Default::default()
            },
            InputEvent {
                kind: EV_ABS,
                code: ABS_Y,
                value: abs_y,
                ..Default::default()
            },
            InputEvent {
                kind: EV_SYN,
                code: SYN_REPORT,
                value: 0,
                ..Default::default()
            },
        ])
    }

    fn relative_move(&mut self, dx: f64, dy: f64) -> Result<()> {
        self.emit(&[
            InputEvent {
                kind: EV_REL,
                code: REL_X,
                value: dx.round() as i32,
                ..Default::default()
            },
            InputEvent {
                kind: EV_REL,
                code: REL_Y,
                value: dy.round() as i32,
                ..Default::default()
            },
            InputEvent {
                kind: EV_SYN,
                code: SYN_REPORT,
                value: 0,
                ..Default::default()
            },
        ])
    }

    fn button(&mut self, button: MouseButton, pressed: bool) -> Result<()> {
        let code = match button {
            MouseButton::Left => BTN_LEFT,
            MouseButton::Right => BTN_RIGHT,
            MouseButton::Middle => BTN_MIDDLE,
            MouseButton::Back => BTN_SIDE,
            MouseButton::Forward => BTN_EXTRA,
        };
        self.emit(&[
            InputEvent {
                kind: EV_KEY,
                code,
                value: i32::from(pressed),
                ..Default::default()
            },
            InputEvent {
                kind: EV_SYN,
                code: SYN_REPORT,
                value: 0,
                ..Default::default()
            },
        ])
    }

    fn wheel(&mut self, delta_x: i32, delta_y: i32) -> Result<()> {
        let mut events = Vec::with_capacity(3);
        if delta_y != 0 {
            events.push(InputEvent {
                kind: EV_REL,
                code: REL_WHEEL,
                value: delta_y,
                ..Default::default()
            });
        }
        if delta_x != 0 {
            events.push(InputEvent {
                kind: EV_REL,
                code: REL_HWHEEL,
                value: delta_x,
                ..Default::default()
            });
        }
        if events.is_empty() {
            return Ok(());
        }
        events.push(InputEvent {
            kind: EV_SYN,
            code: SYN_REPORT,
            value: 0,
            ..Default::default()
        });
        self.emit(&events)
    }

    fn key(&mut self, code: u16, pressed: bool) -> Result<()> {
        self.emit(&[
            InputEvent {
                kind: EV_KEY,
                code,
                value: i32::from(pressed),
                ..Default::default()
            },
            InputEvent {
                kind: EV_SYN,
                code: SYN_REPORT,
                value: 0,
                ..Default::default()
            },
        ])
    }
}

/// Modifier key codes released at session end (evdev).
const MODIFIER_CODES: [u16; 8] = [29, 42, 54, 56, 97, 100, 125, 126];

impl EventPoster for UinputPoster {
    fn post(&mut self, event: PlatformEvent) -> Result<()> {
        match event {
            PlatformEvent::MouseMove { x, y } => self.absolute_move(x, y),
            PlatformEvent::MouseMoveRelative { dx, dy } => self.relative_move(dx, dy),
            PlatformEvent::MouseButton { button, pressed } => self.button(button, pressed),
            PlatformEvent::Wheel { delta_x, delta_y } => self.wheel(delta_x, delta_y),
            PlatformEvent::Key { code, pressed, .. } => self.key(code, pressed),
            PlatformEvent::Text { .. } => Err(EasyRemoteError::new(
                ErrorCode::InputUnsupportedEvent,
                "text injection needs an XKB keymap and is not implemented on uinput",
            )),
        }
    }

    fn release_modifiers(&mut self) -> Result<()> {
        let mut first_error: Option<EasyRemoteError> = None;
        for code in MODIFIER_CODES {
            if let Err(err) = self.key(code, false) {
                first_error.get_or_insert(err);
            }
        }
        match first_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    fn backend_name(&self) -> &'static str {
        "uinput"
    }
}

impl Drop for UinputPoster {
    fn drop(&mut self) {
        if self.created {
            unsafe {
                ioctl(self.file.as_raw_fd(), UI_DEV_DESTROY);
            }
            self.created = false;
        }
    }
}

impl std::fmt::Debug for UinputPoster {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UinputPoster")
            .field("displays", &self.layout.len())
            .field("created", &self.created)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_display_is_optional_and_does_not_panic() {
        let _ = probe_display();
    }

    #[test]
    fn event_struct_matches_the_kernel_layout() {
        // struct input_event is timeval (16 bytes on 64-bit) + u16 + u16 + i32.
        assert_eq!(std::mem::size_of::<TimeVal>(), 16);
        assert_eq!(std::mem::size_of::<InputEvent>(), 24);
    }

    #[test]
    fn absolute_range_constant_matches_evdev() {
        assert_eq!(ABS_MAX, 32767);
    }
}
