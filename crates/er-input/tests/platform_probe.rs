//! Platform integration tests for input injection.
//!
//! The non-ignored tests only query the operating system (display list,
//! permission state, backend construction). The ignored test performs a real
//! pointer move and restores the cursor; it needs the macOS Accessibility
//! permission and is meant for manual runs:
//!
//!     cargo test -p er-input -- --ignored

use er_input::backend;
use er_input::geometry::DisplayLayout;
use er_input::rate::RateLimitPolicy;
use er_input::{EventPoster, PlatformInputSession, PlatformPoster};

#[test]
fn platform_display_layout_is_enumerated_from_the_os() {
    let layout = backend::display_layout();
    assert!(
        !layout.is_empty(),
        "the host must report at least one display"
    );
    let primary = layout.primary().expect("primary display");
    assert_eq!(primary.index, 0);
    assert!(primary.width_pt > 0.0 && primary.height_pt > 0.0);
    assert!(primary.scale_factor >= 1.0);
    assert!(layout.bounds().unwrap().width >= primary.width_pt);
    for display in layout.displays() {
        assert!(
            display.is_valid(),
            "invalid geometry for display {}",
            display.index
        );
    }
}

#[test]
fn poster_construction_matches_the_platform() {
    let poster = PlatformPoster::new_with_layout(DisplayLayout::default()).expect("poster");
    assert!(!poster.layout().is_empty());
    let name = poster.backend_name();
    assert!(!name.is_empty());
    #[cfg(target_os = "macos")]
    assert_eq!(name, "cg-event");
    #[cfg(target_os = "windows")]
    assert_eq!(name, "sendinput");
    #[cfg(target_os = "linux")]
    assert_eq!(name, "uinput");
    // Debug must not panic and must not leak raw handles.
    let rendered = format!("{poster:?}");
    assert!(rendered.contains("displays"));
}

#[test]
fn permission_state_is_queryable() {
    // The value depends on the host (TCC / uinput permissions); the query must
    // simply succeed and be consistent between calls.
    let first = backend::has_permission();
    let second = backend::has_permission();
    assert_eq!(first, second);
}

#[test]
fn platform_session_rejects_an_empty_layout_for_absolute_moves() {
    // A real session never has an empty layout; this checks the error path.
    let result =
        PlatformInputSession::platform(DisplayLayout::default(), RateLimitPolicy::unlimited());
    if let Ok(mut session) = result {
        let event = er_proto::input::InputEvent::PointerMove {
            x: 0.5,
            y: 0.5,
            absolute: true,
            display: 0,
        };
        let err = session.inject(&event).unwrap_err();
        assert_eq!(err.code, er_core::error::ErrorCode::InputInjectionFailed);
    }
}

#[test]
fn platform_session_starts_clean_and_release_all_is_a_no_op() {
    // No event is injected here: typing into whatever window happens to be
    // focused would be a side effect of running the test suite. Bookkeeping is
    // covered by the recording-poster tests; this one only proves that a real
    // session can be built and torn down without touching the desktop.
    let layout = backend::display_layout();
    let mut session =
        PlatformInputSession::platform(layout, RateLimitPolicy::default()).expect("session");
    assert_eq!(session.pressed_keys(), 0);
    assert_eq!(session.pressed_buttons(), 0);
    session
        .release_all()
        .expect("releasing nothing must not fail");
    assert_eq!(session.stats().keys_released, 0);
    assert_eq!(session.stats().buttons_released, 0);
    session.close().expect("close");
}

/// Real pointer move, then restore. Requires Accessibility permission; ignored
/// by default because it visibly moves the user's cursor.
#[test]
#[ignore = "moves the real cursor; requires macOS Accessibility permission"]
fn real_pointer_move_is_restored() {
    if !backend::has_permission() {
        eprintln!("skipping: Accessibility permission is not granted");
        return;
    }
    let Some((original_x, original_y)) = backend::macos::cursor_position() else {
        eprintln!("skipping: cannot read the cursor position");
        return;
    };
    let layout = backend::display_layout();
    let mut session = PlatformInputSession::platform(layout.clone(), RateLimitPolicy::unlimited())
        .expect("session");
    session
        .inject(&er_proto::input::InputEvent::PointerMove {
            x: 0.05,
            y: 0.05,
            absolute: true,
            display: 0,
        })
        .expect("inject pointer move");
    std::thread::sleep(std::time::Duration::from_millis(80));
    let moved = backend::macos::cursor_position().expect("cursor position");
    assert!(moved.0 >= 0.0 && moved.1 >= 0.0);
    // Restore the cursor with a direct poster event (global points).
    let mut poster = PlatformPoster::new_with_layout(layout).expect("poster");
    poster
        .post(er_input::injector::PlatformEvent::MouseMove {
            x: original_x,
            y: original_y,
        })
        .expect("restore cursor");
    assert!(backend::has_permission());
}
