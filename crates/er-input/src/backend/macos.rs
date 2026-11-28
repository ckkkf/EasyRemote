//! macOS input injection through CoreGraphics event taps.
//!
//! The bindings below are declared by hand: no Objective-C bridge and no
//! core-graphics crate, only the stable C API exported by the CoreGraphics and
//! CoreFoundation frameworks. Events are posted into the HID event tap
//! (kCGHIDEventTap), which is what a physical keyboard or trackpad feeds.
//!
//! Permissions: posting synthetic events requires the Accessibility (TCC)
//! permission for the host application. [PlatformPoster::has_permission]
//! queries it with CGPreflightPostEventAccess; injection returns ER-8001 when
//! it is missing, and the permission is re-checked periodically so a
//! mid-session revocation is noticed.
//!
//! Coordinate system: CGEvent positions are global points with the origin at
//! the top-left of the primary display, y growing downwards; secondary displays
//! to the left/above have negative coordinates. That matches
//! [crate::geometry::DisplayLayout] exactly, so no flipping is needed.

use crate::geometry::{DisplayGeometry, DisplayLayout};
use crate::injector::{EventPoster, PlatformEvent};
use crate::mapping;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_proto::input::MouseButton;
use std::ffi::c_void;
use std::ptr;

type CGEventRef = *mut c_void;
type CGEventSourceRef = *mut c_void;
type CFTypeRef = *const c_void;

const K_CG_EVENT_LEFT_MOUSE_DOWN: u32 = 1;
const K_CG_EVENT_LEFT_MOUSE_UP: u32 = 2;
const K_CG_EVENT_RIGHT_MOUSE_DOWN: u32 = 3;
const K_CG_EVENT_RIGHT_MOUSE_UP: u32 = 4;
const K_CG_EVENT_MOUSE_MOVED: u32 = 5;
const K_CG_EVENT_LEFT_MOUSE_DRAGGED: u32 = 6;
const K_CG_EVENT_RIGHT_MOUSE_DRAGGED: u32 = 7;
const K_CG_EVENT_OTHER_MOUSE_DOWN: u32 = 25;
const K_CG_EVENT_OTHER_MOUSE_UP: u32 = 26;
const K_CG_EVENT_OTHER_MOUSE_DRAGGED: u32 = 27;

const K_CG_HID_EVENT_TAP: u32 = 0;
const K_CG_SCROLL_EVENT_UNIT_LINE: u32 = 1;
const K_CG_EVENT_SOURCE_STATE_HID_SYSTEM: u32 = 1;
const K_CG_MOUSE_BUTTON_LEFT: u32 = 0;
const K_CG_MOUSE_BUTTON_RIGHT: u32 = 1;
const K_CG_MOUSE_BUTTON_CENTER: u32 = 2;

/// Maximum UTF-16 units per synthetic text event (CoreGraphics truncates
/// longer strings, and some applications drop them entirely).
const MAX_UNITS_PER_TEXT_EVENT: usize = 20;

/// Modifier keycodes released defensively at session end.
const MODIFIER_KEYCODES: [u16; 8] = [0x38, 0x3c, 0x3b, 0x3e, 0x3a, 0x3d, 0x37, 0x36];

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceCreate(state_id: u32) -> CGEventSourceRef;
    fn CGEventCreateMouseEvent(
        source: CGEventSourceRef,
        mouse_type: u32,
        mouse_cursor_position: CGPoint,
        mouse_button: u32,
    ) -> CGEventRef;
    fn CGEventCreateKeyboardEvent(
        source: CGEventSourceRef,
        virtual_key: u16,
        key_down: bool,
    ) -> CGEventRef;
    fn CGEventKeyboardSetUnicodeString(
        event: CGEventRef,
        string_length: usize,
        unicode_string: *const u16,
    );
    fn CGEventSetFlags(event: CGEventRef, flags: u64);
    fn CGEventPost(tap: u32, event: CGEventRef);
    fn CGEventCreateScrollWheelEvent(
        source: CGEventSourceRef,
        units: u32,
        wheel_count: u32,
        ...
    ) -> CGEventRef;
    fn CGEventCreate(source: CGEventSourceRef) -> CGEventRef;
    fn CGEventGetLocation(event: CGEventRef) -> CGPoint;
    fn CGPreflightPostEventAccess() -> bool;
    fn CGRequestPostEventAccess() -> bool;
    fn CGMainDisplayID() -> u32;
    fn CGGetActiveDisplayList(
        max_displays: u32,
        active_displays: *mut u32,
        display_count: *mut u32,
    ) -> i32;
    fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGDisplayPixelsWide(display: u32) -> usize;
    fn CGDisplayPixelsHigh(display: u32) -> usize;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(value: CFTypeRef);
}

/// Enumerate the active displays as the protocol layout.
///
/// The main display (the one with the menu bar) always becomes ordinal 0, which
/// is what controllers assume when they send `display: 0". Remaining displays
/// keep the CoreGraphics order.
pub fn display_layout() -> DisplayLayout {
    let mut count: u32 = 0;
    let status = unsafe { CGGetActiveDisplayList(0, ptr::null_mut(), &mut count) };
    if status != 0 || count == 0 {
        return DisplayLayout::default();
    }
    let capacity = count.min(32);
    let mut ids = vec![0u32; capacity as usize];
    let mut actual: u32 = 0;
    let status = unsafe { CGGetActiveDisplayList(capacity, ids.as_mut_ptr(), &mut actual) };
    if status != 0 || actual == 0 {
        return DisplayLayout::default();
    }
    ids.truncate(actual as usize);
    let main = unsafe { CGMainDisplayID() };
    let mut displays: Vec<DisplayGeometry> = ids
        .iter()
        .enumerate()
        .map(|(index, id)| {
            let bounds = unsafe { CGDisplayBounds(*id) };
            let pixel_width = unsafe { CGDisplayPixelsWide(*id) } as f64;
            let pixel_height = unsafe { CGDisplayPixelsHigh(*id) } as f64;
            // Backing scale: pixels / points. Some virtual displays report only
            // one axis reliably, so the larger ratio wins.
            let width_scale = if bounds.size.width > 0.0 {
                pixel_width / bounds.size.width
            } else {
                1.0
            };
            let height_scale = if bounds.size.height > 0.0 {
                pixel_height / bounds.size.height
            } else {
                1.0
            };
            let scale = width_scale.max(height_scale).max(1.0);
            DisplayGeometry::new(
                index as u8,
                *id,
                bounds.origin.x,
                bounds.origin.y,
                bounds.size.width,
                bounds.size.height,
                scale,
            )
        })
        .collect();
    if let Some(position) = displays.iter().position(|display| display.id == main) {
        let main_display = displays.remove(position);
        displays.insert(0, main_display);
    }
    for (index, display) in displays.iter_mut().enumerate() {
        display.index = index as u8;
    }
    DisplayLayout::new(displays)
}

/// Current cursor position in global points (real CoreGraphics query).
///
/// Used by the ignored integration test to verify and restore the cursor.
pub fn cursor_position() -> Option<(f64, f64)> {
    unsafe {
        let source = CGEventSourceCreate(K_CG_EVENT_SOURCE_STATE_HID_SYSTEM);
        let event = if source.is_null() {
            CGEventCreate(std::ptr::null_mut())
        } else {
            CGEventCreate(source)
        };
        if event.is_null() {
            return None;
        }
        let point = CGEventGetLocation(event);
        CFRelease(event as CFTypeRef);
        if !source.is_null() {
            CFRelease(source as CFTypeRef);
        }
        Some((point.x, point.y))
    }
}

/// Whether this process may post synthetic events.
pub fn has_permission() -> bool {
    unsafe { CGPreflightPostEventAccess() }
}

/// Ask the system for Accessibility permission (shows the TCC prompt).
pub fn request_permission() -> bool {
    unsafe { CGRequestPostEventAccess() }
}

/// Split text into chunks that a single synthetic key event can carry.
fn text_chunks(text: &str) -> Vec<Vec<u16>> {
    let mut chunks = Vec::new();
    let mut current: Vec<u16> = Vec::new();
    for character in text.chars() {
        let mut buffer = [0u16; 2];
        let encoded = character.encode_utf16(&mut buffer);
        if current.len() + encoded.len() > MAX_UNITS_PER_TEXT_EVENT && !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
        }
        current.extend_from_slice(encoded);
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

/// CoreGraphics event poster.
///
/// SAFETY: the only non-Send member is the CGEventSourceRef handle.
/// CoreGraphics event sources may be used from any thread (CGEventPost is
/// documented as callable from secondary threads), and the poster is confined to
/// one input session thread; the raw handle never crosses threads while in use.
pub struct MacPoster {
    source: CGEventSourceRef,
    layout: DisplayLayout,
    buttons_down: Vec<MouseButton>,
    permission: bool,
    posts_since_check: u32,
}

impl MacPoster {
    /// Create a poster. The display layout is enumerated from CoreGraphics;
    /// the argument is accepted for API symmetry with the Windows backend.
    pub fn new_with_layout(layout: DisplayLayout) -> Result<Self> {
        let source = unsafe { CGEventSourceCreate(K_CG_EVENT_SOURCE_STATE_HID_SYSTEM) };
        if source.is_null() {
            return Err(EasyRemoteError::new(
                ErrorCode::InputInjectionFailed,
                "CoreGraphics refused to create an event source",
            ));
        }
        let layout = if layout.is_empty() {
            display_layout()
        } else {
            layout
        };
        Ok(Self {
            source,
            layout,
            buttons_down: Vec::new(),
            permission: has_permission(),
            posts_since_check: 0,
        })
    }

    pub fn new() -> Result<Self> {
        Self::new_with_layout(DisplayLayout::default())
    }

    pub fn layout(&self) -> &DisplayLayout {
        &self.layout
    }

    fn ensure_permission(&mut self) -> Result<()> {
        if self.permission {
            self.posts_since_check += 1;
            if self.posts_since_check < 128 {
                return Ok(());
            }
            self.posts_since_check = 0;
        }
        self.permission = has_permission();
        if self.permission {
            Ok(())
        } else {
            Err(EasyRemoteError::new(
                ErrorCode::InputPermissionDenied,
                "macOS Accessibility permission is required to inject input",
            )
            .with_detail("System Settings > Privacy & Security > Accessibility"))
        }
    }

    fn current_location(&self) -> Result<CGPoint> {
        let event = unsafe { CGEventCreate(self.source) };
        if event.is_null() {
            return Err(EasyRemoteError::new(
                ErrorCode::InputInjectionFailed,
                "CoreGraphics refused to create a location event",
            ));
        }
        let point = unsafe { CGEventGetLocation(event) };
        unsafe { CFRelease(event as CFTypeRef) };
        Ok(point)
    }

    fn post_event(&self, event: CGEventRef, description: &str) -> Result<()> {
        if event.is_null() {
            return Err(EasyRemoteError::new(
                ErrorCode::InputInjectionFailed,
                format!("CoreGraphics could not build a {description} event"),
            ));
        }
        unsafe {
            CGEventPost(K_CG_HID_EVENT_TAP, event);
            CFRelease(event as CFTypeRef);
        }
        Ok(())
    }

    fn mouse_event_type(&self, button: MouseButton, pressed: bool) -> (u32, u32) {
        match (button, pressed) {
            (MouseButton::Left, true) => (K_CG_EVENT_LEFT_MOUSE_DOWN, K_CG_MOUSE_BUTTON_LEFT),
            (MouseButton::Left, false) => (K_CG_EVENT_LEFT_MOUSE_UP, K_CG_MOUSE_BUTTON_LEFT),
            (MouseButton::Right, true) => (K_CG_EVENT_RIGHT_MOUSE_DOWN, K_CG_MOUSE_BUTTON_RIGHT),
            (MouseButton::Right, false) => (K_CG_EVENT_RIGHT_MOUSE_UP, K_CG_MOUSE_BUTTON_RIGHT),
            (MouseButton::Middle, true) => (K_CG_EVENT_OTHER_MOUSE_DOWN, K_CG_MOUSE_BUTTON_CENTER),
            (MouseButton::Middle, false) => (K_CG_EVENT_OTHER_MOUSE_UP, K_CG_MOUSE_BUTTON_CENTER),
            // Side buttons are exposed as "other" buttons 3 and 4, which is
            // what macOS reports for mice with extra buttons.
            (MouseButton::Back, true) => (K_CG_EVENT_OTHER_MOUSE_DOWN, 3),
            (MouseButton::Back, false) => (K_CG_EVENT_OTHER_MOUSE_UP, 3),
            (MouseButton::Forward, true) => (K_CG_EVENT_OTHER_MOUSE_DOWN, 4),
            (MouseButton::Forward, false) => (K_CG_EVENT_OTHER_MOUSE_UP, 4),
        }
    }

    fn post_move(&mut self, point: CGPoint) -> Result<()> {
        let dragging = !self.buttons_down.is_empty();
        let event_type = if dragging {
            if self.buttons_down.contains(&MouseButton::Right) {
                K_CG_EVENT_RIGHT_MOUSE_DRAGGED
            } else if self.buttons_down.contains(&MouseButton::Left) {
                K_CG_EVENT_LEFT_MOUSE_DRAGGED
            } else {
                K_CG_EVENT_OTHER_MOUSE_DRAGGED
            }
        } else {
            K_CG_EVENT_MOUSE_MOVED
        };
        let button = if self.buttons_down.contains(&MouseButton::Right) {
            K_CG_MOUSE_BUTTON_RIGHT
        } else if self.buttons_down.contains(&MouseButton::Left) {
            K_CG_MOUSE_BUTTON_LEFT
        } else {
            K_CG_MOUSE_BUTTON_CENTER
        };
        let event = unsafe { CGEventCreateMouseEvent(self.source, event_type, point, button) };
        self.post_event(event, "pointer move")
    }

    fn post_button(&mut self, button: MouseButton, pressed: bool) -> Result<()> {
        let point = self.current_location()?;
        let (event_type, native_button) = self.mouse_event_type(button, pressed);
        let event =
            unsafe { CGEventCreateMouseEvent(self.source, event_type, point, native_button) };
        self.post_event(event, "mouse button")?;
        if pressed {
            if !self.buttons_down.contains(&button) {
                self.buttons_down.push(button);
            }
        } else {
            self.buttons_down.retain(|existing| *existing != button);
        }
        Ok(())
    }

    fn post_wheel(&mut self, delta_x: i32, delta_y: i32) -> Result<()> {
        // CoreGraphics scroll units: 1 = lines. The protocol carries detents,
        // which is the same unit on macOS.
        let event = unsafe {
            CGEventCreateScrollWheelEvent(
                self.source,
                K_CG_SCROLL_EVENT_UNIT_LINE,
                2,
                delta_y,
                delta_x,
            )
        };
        self.post_event(event, "scroll wheel")
    }

    fn post_key(&mut self, code: u16, pressed: bool, modifiers: u8) -> Result<()> {
        let event = unsafe { CGEventCreateKeyboardEvent(self.source, code, pressed) };
        if !event.is_null() {
            unsafe { CGEventSetFlags(event, mapping::macos_flags(modifiers)) };
        }
        self.post_event(event, "keyboard")
    }

    fn post_text(&mut self, text: &str) -> Result<()> {
        let chunks = text_chunks(text);
        if chunks.is_empty() {
            return Ok(());
        }
        for chunk in chunks {
            let down = unsafe { CGEventCreateKeyboardEvent(self.source, 0, true) };
            if down.is_null() {
                return Err(EasyRemoteError::new(
                    ErrorCode::InputInjectionFailed,
                    "CoreGraphics could not build a text event",
                ));
            }
            unsafe {
                CGEventKeyboardSetUnicodeString(down, chunk.len(), chunk.as_ptr());
                CGEventPost(K_CG_HID_EVENT_TAP, down);
                CFRelease(down as CFTypeRef);
            }
            // The matching key-up carries no string; it only completes the
            // keystroke so applications do not consider the key stuck.
            let up = unsafe { CGEventCreateKeyboardEvent(self.source, 0, false) };
            self.post_event(up, "text release")?;
        }
        Ok(())
    }
}

unsafe impl Send for MacPoster {}

impl EventPoster for MacPoster {
    fn post(&mut self, event: PlatformEvent) -> Result<()> {
        self.ensure_permission()?;
        match event {
            PlatformEvent::MouseMove { x, y } => self.post_move(CGPoint { x, y }),
            PlatformEvent::MouseMoveRelative { dx, dy } => {
                let current = self.current_location()?;
                self.post_move(CGPoint {
                    x: current.x + dx,
                    y: current.y + dy,
                })
            }
            PlatformEvent::MouseButton { button, pressed } => self.post_button(button, pressed),
            PlatformEvent::Wheel { delta_x, delta_y } => self.post_wheel(delta_x, delta_y),
            PlatformEvent::Key {
                code,
                pressed,
                modifiers,
            } => self.post_key(code, pressed, modifiers),
            PlatformEvent::Text { text } => self.post_text(&text),
        }
    }

    fn release_modifiers(&mut self) -> Result<()> {
        // Defensive sweep: releasing an already-released key is harmless and
        // guarantees that no modifier stays down after a session.
        for code in MODIFIER_KEYCODES {
            let event = unsafe { CGEventCreateKeyboardEvent(self.source, code, false) };
            if !event.is_null() {
                unsafe {
                    CGEventSetFlags(event, 0);
                    CGEventPost(K_CG_HID_EVENT_TAP, event);
                    CFRelease(event as CFTypeRef);
                }
            }
        }
        Ok(())
    }

    fn backend_name(&self) -> &'static str {
        "cg-event"
    }
}

impl Drop for MacPoster {
    fn drop(&mut self) {
        if !self.source.is_null() {
            unsafe { CFRelease(self.source as CFTypeRef) };
            self.source = ptr::null_mut();
        }
    }
}

impl std::fmt::Debug for MacPoster {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacPoster")
            .field("displays", &self.layout.len())
            .field("permission", &self.permission)
            .field("buttons_down", &self.buttons_down)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_chunks_never_split_surrogate_pairs() {
        let text = "abcdefghijklmnopqrstuvwxyz";
        let chunks = text_chunks(text);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), MAX_UNITS_PER_TEXT_EVENT);
        let total: usize = chunks.iter().map(Vec::len).sum();
        assert_eq!(total, 26);
        // Emoji are surrogate pairs (2 units) and must stay in one chunk.
        let emoji = text_chunks("😀😀😀");
        assert_eq!(emoji.len(), 1);
        assert_eq!(emoji[0].len(), 6);
    }

    #[test]
    fn text_chunks_handle_mixed_widths() {
        let chunks = text_chunks("a😀b😀c😀d😀e😀f😀g😀h😀i😀j😀k");
        for chunk in &chunks {
            assert!(chunk.len() <= MAX_UNITS_PER_TEXT_EVENT);
            // A chunk must stay valid UTF-16: splitting a surrogate pair would
            // make from_utf16 fail.
            assert!(
                String::from_utf16(chunk).is_ok(),
                "chunk split a surrogate pair"
            );
        }
        let total: usize = chunks.iter().map(Vec::len).sum();
        // 11 BMP letters plus 10 emoji (2 UTF-16 units each).
        assert_eq!(total, 11 + 2 * 10);
    }

    #[test]
    fn display_enumeration_finds_the_main_display() {
        let layout = display_layout();
        assert!(!layout.is_empty(), "at least one display must be active");
        let primary = layout.primary().expect("primary display");
        assert_eq!(primary.index, 0);
        assert!(primary.width_pt > 0.0 && primary.height_pt > 0.0);
        assert!(primary.scale_factor >= 1.0);
        // Retina panels report more pixels than points.
        assert!(primary.pixel_width() >= primary.width_pt as u32);
    }

    #[test]
    fn permission_probe_is_safe_to_call() {
        // The result depends on the TCC state of the test runner; the call
        // itself must never crash.
        let _ = has_permission();
    }

    #[test]
    fn poster_uses_the_enumerated_layout_when_none_is_given() {
        let poster = MacPoster::new().expect("event source");
        assert!(!poster.layout().is_empty());
        assert_eq!(poster.backend_name(), "cg-event");
    }
}
