//! Input event mapping and native injection.
//!
//! The controller sends [er_proto::input::InputEvent] values: HID key usages,
//! normalised pointer coordinates and click/wheel/text events. This crate turns
//! them into native desktop input:
//!
//! * [mapping] maps HID usages to macOS virtual key codes, Windows virtual-key
//!   codes and Linux evdev codes;
//! * [geometry] converts normalised display coordinates to global desktop
//!   points across multi-display arrangements and Retina scaling;
//! * [rate] bounds the event rate a controller may impose on the host;
//! * [injector] owns the platform-independent session logic: rate limiting,
//!   coordinate resolution and, most importantly, key/button tracking so that
//!   [injector::InputSession::release_all] never leaves a stuck modifier;
//! * [backend] talks to CoreGraphics, SendInput or uinput.
//!
//! Platform coverage: the macOS backend (CoreGraphics) is implemented and
//! tested here. The Windows (SendInput) and Linux (uinput) backends contain real
//! code but are compiled only on their own platforms and were not executed on
//! this host; see the module documentation for the known gaps (per-monitor DPI
//! on Windows, Unicode text on Linux).
//!
//! Permissions: macOS requires Accessibility (TCC) permission, Linux requires
//! access to `/dev/uinput` (root or the `uinput` group). Both are reported as
//! ER-8001 so the UI can prompt for the right thing; injection failures are
//! ER-8002.

pub mod backend;
pub mod capture;
pub mod geometry;
pub mod gesture;
pub mod ime;
pub mod injector;
pub mod mapping;
pub mod rate;

pub use backend::PlatformPoster;
pub use geometry::{DisplayGeometry, DisplayLayout, Rect};
pub use gesture::{GestureConfig, TouchGestureMapper};
pub use ime::{ImeAction, ImeComposer, ImeState};
pub use injector::{EventPoster, InputSession, InputStats, PlatformEvent, PlatformInputSession};
pub use rate::{RateLimitPolicy, RateLimiter};
