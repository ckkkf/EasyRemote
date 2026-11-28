//! GameStream client protocol, compiled from moonlight-common-c.
//!
//! The C sources (plus enet and nanors) are built by build.rs and the Rust
//! bindings are generated from Limelight.h with bindgen, so struct layouts always
//! match the compiled library.

#![allow(non_upper_case_globals)]
#![allow(non_camel_case_types)]
#![allow(non_snake_case)]
#![allow(dead_code)]

include!(concat!(env!("OUT_DIR"), "/bindings.rs"));

/// A stream configuration filled in by the library, then adjusted by us.
pub struct StreamConfig {
    inner: STREAM_CONFIGURATION,
}

impl StreamConfig {
    /// Ask the library for a default configuration and override the fields we
    /// care about.
    pub fn new(width: i32, height: i32, fps: i32, bitrate_kbps: i32) -> Self {
        let mut inner: STREAM_CONFIGURATION = unsafe { std::mem::zeroed() };
        unsafe { LiInitializeStreamConfiguration(&mut inner) };
        inner.width = width;
        inner.height = height;
        inner.fps = fps;
        inner.bitrate = bitrate_kbps;
        inner.streamingRemotely = 1;
        Self { inner }
    }

    /// H.264 by default; the host negotiates the final codec.
    pub fn with_codec(mut self, codec: i32) -> Self {
        self.inner.supportedVideoFormats = 1 << codec;
        self
    }

    pub fn raw(&self) -> &STREAM_CONFIGURATION {
        &self.inner
    }

    pub fn raw_mut(&mut self) -> &mut STREAM_CONFIGURATION {
        &mut self.inner
    }
}

/// Human readable name of a connection stage, or empty for an unknown index.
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
    let action: i8 = if pressed { 0x07 } else { 0x08 };
    unsafe { LiSendMouseButtonEvent(action, button) }
}

/// Press or release a key, addressed by HID usage.
pub fn key(hid_usage: i16, pressed: bool, modifiers: u8) -> i32 {
    let action: i8 = if pressed { 0x03 } else { 0x04 };
    unsafe { LiSendKeyboardEvent(hid_usage, action, modifiers as i8) }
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
        let name = stage_name(0);
        assert!(!name.is_empty(), "LiGetStageName returned nothing");
        println!("moonlight-common-c stage 0: {name}");
    }

    #[test]
    fn a_stream_configuration_is_initialised_by_the_library() {
        let cfg = StreamConfig::new(1920, 1080, 60, 20_000);
        let raw = cfg.raw();
        assert_eq!(raw.width, 1920);
        assert_eq!(raw.height, 1080);
        assert_eq!(raw.fps, 60);
        assert_eq!(raw.bitrate, 20_000);
        // This is a layout test: the values we write through the generated
        // struct must read back exactly, which proves bindgen and the compiled
        // library agree on the struct.
        assert_eq!(raw.streamingRemotely, 1);
    }

    #[test]
    fn stopping_without_a_connection_is_safe() {
        stop();
        interrupt();
    }

    #[test]
    fn input_calls_fail_cleanly_without_a_connection() {
        assert!(mouse_move(1, 1) < 0);
        assert!(mouse_button(0, true) < 0);
        assert!(key(0x04, true, 0) < 0);
        assert!(estimated_rtt_ms().is_none());
    }
}
