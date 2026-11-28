//! Native input backends.
//!
//! | platform | mechanism | status |
//! |----------|-----------|--------|
//! | macOS | CoreGraphics CGEventPost | implemented, tested here |
//! | Windows | SendInput (user32) | real code, unverified here |
//! | Linux | uinput + evdev | real code, unverified here |
//!
//! Every backend exposes the same surface: `PlatformPoster::new`,
//! `new_with_layout`, `display_layout`, `has_permission`,
//! `request_permission` and the [crate::injector::EventPoster] implementation.

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "macos")]
pub use macos::{display_layout, has_permission, request_permission, MacPoster as PlatformPoster};

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::{
    display_layout, has_permission, request_permission, WindowsPoster as PlatformPoster,
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{
    display_layout, has_permission, request_permission, UinputPoster as PlatformPoster,
};

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
compile_error!("er-input supports macOS, Windows and Linux only");
