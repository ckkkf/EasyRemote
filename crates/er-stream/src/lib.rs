//! GameStream client protocol, compiled from moonlight-common-c.
//!
//! moonlight-common-c is vendored under third_party/moonlight-common-c and its C
//! sources (plus the enet and nanors submodules) are built by build.rs, so the
//! streaming protocol is part of this binary rather than an external library.
//!
//! Only the surface EasyRemote drives is declared here; the struct-heavy
//! connection API is added as the session layer is wired.

use std::os::raw::{c_char, c_int};

extern "C" {
    /// Human readable name of a connection stage.
    fn LiGetStageName(stage: c_int) -> *const c_char;
    /// Stop the current connection. Safe when none is active.
    fn LiStopConnection();
    /// Interrupt a connection attempt without tearing down state.
    fn LiInterruptConnection();
    /// Relative mouse movement, in the protocol's units.
    fn LiSendMouseMoveEvent(delta_x: i16, delta_y: i16) -> c_int;
    /// Mouse button: action 0x07 = press, 0x08 = release.
    fn LiSendMouseButtonEvent(action: u8, button: c_int) -> c_int;
    /// Keyboard: HID usage as keyCode, 0x03 = press, 0x04 = release.
    fn LiSendKeyboardEvent(key_code: i16, key_action: u8, modifiers: u8) -> c_int;
    /// Estimated round-trip time to the host, in milliseconds.
    fn LiGetEstimatedRttInfo(rtt: *mut u32, variance: *mut u32) -> bool;
}

/// Name of a connection stage, or an empty string for an unknown index.
pub fn stage_name(stage: i32) -> String {
    unsafe {
        let ptr = LiGetStageName(stage);
        if ptr.is_null() {
            return String::new();
        }
        std::ffi::CStr::from_ptr(ptr).to_string_lossy().into_owned()
    }
}

/// Stop any in-flight connection. Idempotent.
pub fn stop() {
    unsafe { LiStopConnection() }
}

/// Abort a connection attempt.
pub fn interrupt() {
    unsafe { LiInterruptConnection() }
}

/// Send a relative mouse move.
pub fn mouse_move(dx: i16, dy: i16) -> i32 {
    unsafe { LiSendMouseMoveEvent(dx, dy) }
}

/// Press or release a mouse button (0 = left, 1 = middle, 2 = right).
pub fn mouse_button(button: i32, pressed: bool) -> i32 {
    // The protocol uses 0x07 for press and 0x08 for release.
    let action: u8 = if pressed { 0x07 } else { 0x08 };
    unsafe { LiSendMouseButtonEvent(action, button) }
}

/// Press or release a key, addressed by HID usage.
pub fn key(hid_usage: i16, pressed: bool, modifiers: u8) -> i32 {
    let action: u8 = if pressed { 0x03 } else { 0x04 };
    unsafe { LiSendKeyboardEvent(hid_usage, action, modifiers) }
}

/// Estimated RTT in milliseconds, or None before a connection exists.
pub fn estimated_rtt_ms() -> Option<u32> {
    let mut rtt: u32 = 0;
    let mut variance: u32 = 0;
    let ok = unsafe { LiGetEstimatedRttInfo(&mut rtt, &mut variance) };
    if ok {
        Some(rtt)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_vendored_protocol_library_is_linked() {
        // Proves the C sources compiled and the symbols resolved.
        let name = stage_name(0);
        assert!(!name.is_empty(), "LiGetStageName returned nothing");
        println!("moonlight-common-c stage 0: {name}");
    }

    #[test]
    fn stopping_without_a_connection_is_safe() {
        stop();
        interrupt();
    }

    #[test]
    fn input_calls_fail_cleanly_without_a_connection() {
        // The library returns a negative value when there is no session; the
        // important part is that the call does not crash.
        assert!(mouse_move(1, 1) < 0);
        assert!(mouse_button(0, true) < 0);
        assert!(key(0x04, true, 0) < 0);
        assert!(estimated_rtt_ms().is_none());
    }
}
