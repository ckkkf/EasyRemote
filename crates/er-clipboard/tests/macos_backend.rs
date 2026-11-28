//! Real macOS clipboard backend test.
//!
//! Ignored by default: it writes the user's clipboard. It restores the previous
//! content at the end, but that restore races with anything else copying at the
//! same moment, so it is opt-in:
//!
//! \`\`\`
//! cargo test -p er-clipboard --test macos_backend -- --ignored
//! \`\`\`

#![cfg(target_os = "macos")]

use er_clipboard::{ClipboardBackend, MacOsPbcopyBackend};

#[test]
#[ignore = "writes the real macOS clipboard; run explicitly with --ignored"]
fn pbcopy_roundtrip_and_restore() {
    let backend = MacOsPbcopyBackend::new();
    let original = backend.read_text().expect("read original clipboard");
    let marker = format!("er-clipboard-roundtrip-{}", std::process::id());

    backend.write_text(&marker).expect("write marker");
    let readback = backend
        .read_text()
        .expect("read marker")
        .expect("clipboard must not be empty");
    // pbcopy/pbpaste may append a newline; compare the payload, not the framing.
    assert_eq!(readback.trim_end_matches('\n'), marker);

    match original {
        Some(text) => backend.write_text(&text).expect("restore clipboard"),
        None => backend.write_text("").expect("clear clipboard"),
    }
}

#[test]
#[ignore = "writes the real macOS clipboard; run explicitly with --ignored"]
fn pbcopy_handles_multiline_and_unicode() {
    let backend = MacOsPbcopyBackend::new();
    let original = backend.read_text().expect("read original clipboard");
    let marker = "line one\nline two\n中文剪贴板 ✅";

    backend.write_text(marker).expect("write");
    let readback = backend.read_text().expect("read").expect("non-empty");
    assert_eq!(readback.trim_end_matches('\n'), marker);

    match original {
        Some(text) => backend.write_text(&text).expect("restore"),
        None => backend.write_text("").expect("clear"),
    }
}
