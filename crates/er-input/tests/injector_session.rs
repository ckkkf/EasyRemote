//! Injection session behaviour tested through the public API.
//!
//! These tests exercise the real session logic (coordinate resolution, rate
//! limiting, key tracking and release) against a recording EventPoster, so no
//! event reaches the desktop. The native backends are covered separately by the
//! platform integration tests.

use er_core::error::ErrorCode;
use er_input::geometry::{DisplayGeometry, DisplayLayout};
use er_input::injector::{EventPoster, InputSession, PlatformEvent};
use er_input::rate::RateLimitPolicy;
use er_proto::input::{modifiers, GamepadState, InputEvent, KeyCode, MouseButton, TouchPhase};
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct RecordingPoster {
    log: Arc<Mutex<Vec<PlatformEvent>>>,
    fail_next_with: Option<ErrorCode>,
}

impl RecordingPoster {
    fn new() -> Self {
        Self::default()
    }

    fn entries(&self) -> Vec<PlatformEvent> {
        self.log.lock().unwrap().clone()
    }
}

impl EventPoster for RecordingPoster {
    fn post(&mut self, event: PlatformEvent) -> er_core::error::Result<()> {
        if let Some(code) = self.fail_next_with.take() {
            return Err(er_core::error::EasyRemoteError::new(
                code,
                "synthetic backend failure",
            ));
        }
        self.log.lock().unwrap().push(event);
        Ok(())
    }

    fn release_modifiers(&mut self) -> er_core::error::Result<()> {
        Ok(())
    }

    fn backend_name(&self) -> &'static str {
        "recording"
    }
}

fn layout() -> DisplayLayout {
    DisplayLayout::new(vec![
        DisplayGeometry::new(0, 1, 0.0, 0.0, 1000.0, 800.0, 2.0),
        DisplayGeometry::new(1, 2, -1200.0, 0.0, 1200.0, 900.0, 1.0),
    ])
}

fn session() -> InputSession<RecordingPoster> {
    InputSession::new(RecordingPoster::new(), layout(), RateLimitPolicy::default())
}

fn hid_code(hid: u16) -> KeyCode {
    KeyCode::new(hid)
}

fn native_key(hid: u8) -> u16 {
    er_input::mapping::keycode(hid).expect("key must map on this platform")
}

#[test]
fn key_press_is_mapped_and_tracked() {
    let mut session = session();
    session
        .inject(&InputEvent::Key {
            code: hid_code(0x04),
            pressed: true,
            modifiers: 0,
        })
        .unwrap();
    assert_eq!(session.pressed_keys(), 1);
    assert_eq!(
        session.poster().entries(),
        vec![PlatformEvent::Key {
            code: native_key(0x04),
            pressed: true,
            modifiers: 0
        }]
    );
    session
        .inject(&InputEvent::Key {
            code: hid_code(0x04),
            pressed: false,
            modifiers: 0,
        })
        .unwrap();
    assert_eq!(session.pressed_keys(), 0);
}

#[test]
fn modifier_mask_is_forwarded_to_the_backend() {
    let mut session = session();
    let mask = modifiers::LEFT_SHIFT | modifiers::LEFT_CTRL;
    session
        .inject(&InputEvent::Key {
            code: hid_code(0x04),
            pressed: true,
            modifiers: mask,
        })
        .unwrap();
    assert_eq!(
        session.poster().entries(),
        vec![PlatformEvent::Key {
            code: native_key(0x04),
            pressed: true,
            modifiers: mask
        }]
    );
}

#[test]
fn modifier_keys_are_tracked_like_any_other_key() {
    let mut session = session();
    session
        .inject(&InputEvent::Key {
            code: hid_code(0xe1),
            pressed: true,
            modifiers: modifiers::LEFT_SHIFT,
        })
        .unwrap();
    assert_eq!(session.pressed_keys(), 1);
    session
        .inject(&InputEvent::Key {
            code: hid_code(0xe1),
            pressed: false,
            modifiers: 0,
        })
        .unwrap();
    assert_eq!(session.pressed_keys(), 0);
}

#[test]
fn release_all_clears_keys_and_buttons() {
    let mut session = session();
    for hid in [0x04u16, 0xe1] {
        session
            .inject(&InputEvent::Key {
                code: hid_code(hid),
                pressed: true,
                modifiers: 0,
            })
            .unwrap();
    }
    session
        .inject(&InputEvent::PointerButton {
            button: MouseButton::Left,
            pressed: true,
        })
        .unwrap();
    session
        .inject(&InputEvent::PointerButton {
            button: MouseButton::Right,
            pressed: true,
        })
        .unwrap();
    assert_eq!(session.pressed_keys(), 2);
    assert_eq!(session.pressed_buttons(), 2);

    session.release_all().unwrap();
    assert_eq!(session.pressed_keys(), 0);
    assert_eq!(session.pressed_buttons(), 0);
    assert_eq!(session.stats().keys_released, 2);
    assert_eq!(session.stats().buttons_released, 2);
    let entries = session.poster().entries();
    // Two key presses, two button presses, then four releases.
    assert_eq!(entries.len(), 8);
    assert!(matches!(
        entries[2],
        PlatformEvent::MouseButton { pressed: true, .. }
    ));
    assert!(entries[4..].iter().all(|event| matches!(
        event,
        PlatformEvent::Key { pressed: false, .. }
            | PlatformEvent::MouseButton { pressed: false, .. }
    )));

    // A second release must not repeat the events.
    session.release_all().unwrap();
    assert_eq!(session.poster().entries().len(), 8);
}

#[test]
fn release_all_ignores_the_rate_limiter() {
    let mut session =
        InputSession::new(RecordingPoster::new(), layout(), RateLimitPolicy::new(1, 1));
    session
        .inject(&InputEvent::Key {
            code: hid_code(0x04),
            pressed: true,
            modifiers: 0,
        })
        .unwrap();
    // The bucket is empty now.
    let err = session
        .inject(&InputEvent::Key {
            code: hid_code(0x05),
            pressed: true,
            modifiers: 0,
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InputRateLimited);
    assert_eq!(session.stats().rate_limited, 1);

    session.inject(&InputEvent::ReleaseAll).unwrap();
    assert_eq!(session.pressed_keys(), 0);
    assert!(session
        .poster()
        .entries()
        .iter()
        .any(|event| matches!(event, PlatformEvent::Key { pressed: false, .. })));
}

#[test]
fn rate_limit_rejects_oversized_bursts() {
    let mut session = InputSession::new(
        RecordingPoster::new(),
        layout(),
        RateLimitPolicy::new(100, 3),
    );
    for delta in 0..3 {
        session
            .inject(&InputEvent::Wheel {
                delta_x: 0,
                delta_y: delta,
            })
            .unwrap();
    }
    let err = session
        .inject(&InputEvent::Wheel {
            delta_x: 0,
            delta_y: 4,
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InputRateLimited);
    assert_eq!(session.stats().accepted, 3);
    assert_eq!(session.stats().rate_limited, 1);
}

#[test]
fn absolute_pointer_uses_the_selected_display() {
    let mut session = session();
    session
        .inject(&InputEvent::PointerMove {
            x: 0.5,
            y: 0.5,
            absolute: true,
            display: 1,
        })
        .unwrap();
    assert_eq!(
        session.poster().entries(),
        vec![PlatformEvent::MouseMove {
            x: -600.0,
            y: 450.0
        }]
    );
}

#[test]
fn absolute_pointer_rejects_unknown_displays() {
    let mut session = session();
    let err = session
        .inject(&InputEvent::PointerMove {
            x: 0.5,
            y: 0.5,
            absolute: true,
            display: 9,
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InputInjectionFailed);
    assert!(session.poster().entries().is_empty());
}

#[test]
fn relative_pointer_is_forwarded_as_a_delta() {
    let mut session = session();
    session
        .inject(&InputEvent::PointerMove {
            x: -4.0,
            y: 8.0,
            absolute: false,
            display: 0,
        })
        .unwrap();
    assert_eq!(
        session.poster().entries(),
        vec![PlatformEvent::MouseMoveRelative { dx: -4.0, dy: 8.0 }]
    );
}

#[test]
fn unsupported_hid_usage_is_reported_as_8003() {
    let mut session = session();
    let err = session
        .inject(&InputEvent::Key {
            code: hid_code(0x0fff),
            pressed: true,
            modifiers: 0,
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InputUnsupportedEvent);
    assert_eq!(session.stats().unsupported, 1);
}

#[test]
fn touch_and_gamepad_are_rejected() {
    let mut session = session();
    let touch = InputEvent::Touch {
        id: 0,
        phase: TouchPhase::Down,
        x: 0.5,
        y: 0.5,
        pressure: 0.5,
    };
    assert_eq!(
        session.inject(&touch).unwrap_err().code,
        ErrorCode::InputUnsupportedEvent
    );
    let gamepad = InputEvent::Gamepad {
        index: 0,
        state: GamepadState::default(),
    };
    assert_eq!(
        session.inject(&gamepad).unwrap_err().code,
        ErrorCode::InputUnsupportedEvent
    );
}

#[test]
fn text_is_forwarded_verbatim() {
    let mut session = session();
    session
        .inject(&InputEvent::Text {
            text: "hello 世界".into(),
        })
        .unwrap();
    assert_eq!(
        session.poster().entries(),
        vec![PlatformEvent::Text {
            text: "hello 世界".into()
        }]
    );
}

#[test]
fn backend_failures_are_counted_and_propagated() {
    let mut poster = RecordingPoster::new();
    poster.fail_next_with = Some(ErrorCode::InputPermissionDenied);
    let mut session = InputSession::new(poster, layout(), RateLimitPolicy::default());
    let err = session
        .inject(&InputEvent::Wheel {
            delta_x: 0,
            delta_y: 1,
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InputPermissionDenied);
    assert_eq!(session.stats().failed, 1);
}

#[test]
fn closed_session_rejects_events_but_releases_first() {
    let mut session = session();
    session
        .inject(&InputEvent::Key {
            code: hid_code(0x04),
            pressed: true,
            modifiers: 0,
        })
        .unwrap();
    session.close().unwrap();
    assert_eq!(session.pressed_keys(), 0);
    let err = session
        .inject(&InputEvent::Wheel {
            delta_x: 0,
            delta_y: 1,
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InputInjectionFailed);
}

#[test]
fn dropping_a_session_releases_pressed_keys() {
    let poster = RecordingPoster::new();
    let log = Arc::clone(&poster.log);
    {
        let mut session = InputSession::new(poster, layout(), RateLimitPolicy::default());
        session
            .inject(&InputEvent::Key {
                code: hid_code(0x04),
                pressed: true,
                modifiers: 0,
            })
            .unwrap();
    }
    let entries = log.lock().unwrap().clone();
    assert_eq!(entries.len(), 2);
    assert!(matches!(
        entries[1],
        PlatformEvent::Key { pressed: false, .. }
    ));
}
