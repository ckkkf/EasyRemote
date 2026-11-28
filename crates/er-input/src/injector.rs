//! Platform-independent input injection pipeline.
//!
//! [InputSession] owns everything that must happen before a native event is
//! posted:
//!
//! * protocol validation (delegated to er-proto);
//! * rate limiting, so a broken controller cannot flood the host with
//!   syscalls;
//! * coordinate conversion from normalised display space to global desktop
//!   points, including multi-display layouts and Retina scaling;
//! * key/button bookkeeping, so [InputSession::release_all] can guarantee that
//!   no key or button stays pressed after a session ends.
//!
//! The native side is abstracted by [EventPoster]. Production uses
//! [crate::backend::PlatformPoster]; tests use a recording poster to verify the
//! bookkeeping without injecting anything into the real desktop.

use crate::backend::PlatformPoster;
use crate::geometry::DisplayLayout;
use crate::rate::{RateLimitPolicy, RateLimiter};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_proto::input::{InputEvent, MouseButton};
use std::collections::BTreeSet;

/// One native event handed to a backend.
#[derive(Debug, Clone, PartialEq)]
pub enum PlatformEvent {
    /// Absolute cursor position in global desktop points.
    MouseMove {
        x: f64,
        y: f64,
    },
    /// Relative cursor movement in points.
    MouseMoveRelative {
        dx: f64,
        dy: f64,
    },
    MouseButton {
        button: MouseButton,
        pressed: bool,
    },
    /// Wheel deltas in native detents (Windows uses 120 per detent).
    Wheel {
        delta_x: i32,
        delta_y: i32,
    },
    /// Native key code for the current platform.
    Key {
        code: u16,
        pressed: bool,
        modifiers: u8,
    },
    /// Unicode text injection (IME / non-ASCII input).
    Text {
        text: String,
    },
}

/// Native event sink.
pub trait EventPoster: Send {
    fn post(&mut self, event: PlatformEvent) -> Result<()>;
    /// Release the modifier keys defensively. Called by
    /// [InputSession::release_all] after the tracked keys have been released.
    fn release_modifiers(&mut self) -> Result<()>;
    fn backend_name(&self) -> &'static str;
}

/// Counters for one session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InputStats {
    pub accepted: u64,
    pub rate_limited: u64,
    pub unsupported: u64,
    pub failed: u64,
    pub keys_released: u64,
    pub buttons_released: u64,
}

/// Injects controller events into the host desktop.
pub struct InputSession<P: EventPoster> {
    poster: P,
    layout: DisplayLayout,
    limiter: RateLimiter,
    pressed_keys: BTreeSet<u16>,
    pressed_buttons: Vec<MouseButton>,
    stats: InputStats,
    closed: bool,
}

impl<P: EventPoster> InputSession<P> {
    pub fn new(poster: P, layout: DisplayLayout, policy: RateLimitPolicy) -> Self {
        Self {
            poster,
            layout,
            limiter: RateLimiter::new(policy),
            pressed_keys: BTreeSet::new(),
            pressed_buttons: Vec::new(),
            stats: InputStats::default(),
            closed: false,
        }
    }

    pub fn poster(&self) -> &P {
        &self.poster
    }

    pub fn layout(&self) -> &DisplayLayout {
        &self.layout
    }

    pub fn stats(&self) -> InputStats {
        self.stats
    }

    pub fn pressed_keys(&self) -> usize {
        self.pressed_keys.len()
    }

    pub fn pressed_buttons(&self) -> usize {
        self.pressed_buttons.len()
    }

    /// Inject one protocol event.
    pub fn inject(&mut self, event: &InputEvent) -> Result<()> {
        if self.closed {
            return Err(EasyRemoteError::new(
                ErrorCode::InputInjectionFailed,
                "input session is closed",
            ));
        }
        event.validate()?;
        match event {
            InputEvent::ReleaseAll => self.release_all(),
            InputEvent::Key {
                code,
                pressed,
                modifiers,
            } => {
                if code.0 > 0xff {
                    self.stats.unsupported += 1;
                    return Err(EasyRemoteError::new(
                        ErrorCode::InputUnsupportedEvent,
                        format!("HID usage {:#06x} exceeds the keyboard page", code.0),
                    ));
                }
                let hid = code.hid();
                if hid == 0 {
                    self.stats.unsupported += 1;
                    return Err(EasyRemoteError::new(
                        ErrorCode::InputUnsupportedEvent,
                        "HID usage 0 is not a key",
                    ));
                }
                let native = match crate::mapping::keycode(hid) {
                    Some(code) => code,
                    None => {
                        self.stats.unsupported += 1;
                        return Err(EasyRemoteError::new(
                            ErrorCode::InputUnsupportedEvent,
                            format!("HID usage {hid:#04x} has no native key code on this platform"),
                        ));
                    }
                };
                self.dispatch(PlatformEvent::Key {
                    code: native,
                    pressed: *pressed,
                    modifiers: *modifiers,
                })?;
                if *pressed {
                    self.pressed_keys.insert(native);
                } else {
                    self.pressed_keys.remove(&native);
                }
                Ok(())
            }
            InputEvent::Text { text } => {
                if text.is_empty() {
                    return Ok(());
                }
                self.dispatch(PlatformEvent::Text { text: text.clone() })
            }
            InputEvent::PointerMove {
                x,
                y,
                absolute,
                display,
            } => {
                if *absolute {
                    let (gx, gy) = self
                        .layout
                        .resolve_absolute(*display, *x as f64, *y as f64)?;
                    self.dispatch(PlatformEvent::MouseMove { x: gx, y: gy })
                } else {
                    self.dispatch(PlatformEvent::MouseMoveRelative {
                        dx: *x as f64,
                        dy: *y as f64,
                    })
                }
            }
            InputEvent::PointerButton { button, pressed } => {
                self.dispatch(PlatformEvent::MouseButton {
                    button: *button,
                    pressed: *pressed,
                })?;
                if *pressed {
                    if !self.pressed_buttons.contains(button) {
                        self.pressed_buttons.push(*button);
                    }
                } else {
                    self.pressed_buttons.retain(|existing| existing != button);
                }
                Ok(())
            }
            InputEvent::Wheel { delta_x, delta_y } => self.dispatch(PlatformEvent::Wheel {
                delta_x: *delta_x,
                delta_y: *delta_y,
            }),
            InputEvent::Touch { .. } => {
                self.stats.unsupported += 1;
                Err(EasyRemoteError::new(
                    ErrorCode::InputUnsupportedEvent,
                    "touch injection is not implemented by the desktop backend",
                ))
            }
            InputEvent::Gamepad { .. } => {
                self.stats.unsupported += 1;
                Err(EasyRemoteError::new(
                    ErrorCode::InputUnsupportedEvent,
                    "gamepad injection is not implemented by the desktop backend",
                ))
            }
        }
    }

    fn dispatch(&mut self, event: PlatformEvent) -> Result<()> {
        if !self.limiter.try_acquire() {
            self.stats.rate_limited += 1;
            return Err(EasyRemoteError::new(
                ErrorCode::InputRateLimited,
                "input rate limit exceeded",
            )
            .with_detail(format!(
                "{} events/s, next token in ~{} ms",
                self.limiter.policy().events_per_second,
                self.limiter.time_until_available().as_millis()
            )));
        }
        match self.poster.post(event) {
            Ok(()) => {
                self.stats.accepted += 1;
                Ok(())
            }
            Err(err) => {
                match err.code {
                    ErrorCode::InputUnsupportedEvent => self.stats.unsupported += 1,
                    _ => self.stats.failed += 1,
                }
                Err(err)
            }
        }
    }

    /// Release every key and button this session pressed.
    ///
    /// Always runs, even when the rate limiter is exhausted: a stuck Shift key
    /// is worse than one extra event. Every press is attempted; the first
    /// error is returned afterwards.
    pub fn release_all(&mut self) -> Result<()> {
        let mut first_error: Option<EasyRemoteError> = None;
        for code in std::mem::take(&mut self.pressed_keys) {
            match self.poster.post(PlatformEvent::Key {
                code,
                pressed: false,
                modifiers: 0,
            }) {
                Ok(()) => self.stats.keys_released += 1,
                Err(err) => {
                    first_error.get_or_insert(err);
                }
            }
        }
        for button in std::mem::take(&mut self.pressed_buttons) {
            match self.poster.post(PlatformEvent::MouseButton {
                button,
                pressed: false,
            }) {
                Ok(()) => self.stats.buttons_released += 1,
                Err(err) => {
                    first_error.get_or_insert(err);
                }
            }
        }
        if let Err(err) = self.poster.release_modifiers() {
            first_error.get_or_insert(err);
        }
        match first_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    /// Release everything and refuse further events.
    pub fn close(&mut self) -> Result<()> {
        let result = self.release_all();
        self.closed = true;
        result
    }
}

impl<P: EventPoster> Drop for InputSession<P> {
    fn drop(&mut self) {
        if !self.closed {
            // Best effort: a dropped session must never leave a key down.
            let _ = self.release_all();
        }
    }
}

impl<P: EventPoster> std::fmt::Debug for InputSession<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InputSession")
            .field("backend", &self.poster.backend_name())
            .field("displays", &self.layout.len())
            .field("pressed_keys", &self.pressed_keys.len())
            .field("pressed_buttons", &self.pressed_buttons.len())
            .finish()
    }
}

/// Session bound to the native backend of the current platform.
pub type PlatformInputSession = InputSession<PlatformPoster>;

impl PlatformInputSession {
    /// Create a session for the real desktop.
    pub fn platform(layout: DisplayLayout, policy: RateLimitPolicy) -> Result<Self> {
        let poster = PlatformPoster::new_with_layout(layout.clone())?;
        Ok(Self::new(poster, layout, policy))
    }
}
