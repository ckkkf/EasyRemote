//! Clipboard synchronisation with loop suppression.
//!
//! V1 scope is plain UTF-8 text in both directions. The pieces are:
//!
//! * [\`backend::ClipboardBackend\`]: a blocking OS clipboard abstraction, with a
//!   real macOS implementation (\`pbcopy\`/\`pbpaste\`, marked V1 because
//!   NSPasteboard is the long-term plan) and an in-memory backend used by tests;
//! * [\`permission::ClipboardPermission\`]: remote writes are denied until the
//!   user allows them, independent of the sync switches;
//! * [\`engine::ClipboardSync\`]: the state machine that polls the local
//!   clipboard, de-duplicates by content digest, tags every outbound update with
//!   its origin, suppresses echoes (so A -> B -> A cannot loop), enforces size
//!   and format limits, keeps \`seq\` monotonic per origin and backs off after
//!   failures.
//!
//! The backend trait is synchronous on purpose: NSPasteboard, X11 and Win32 all
//! expose blocking, thread-affine APIs. The engine moves every call onto
//! \`tokio::task::spawn_blocking\`, so async callers never block an executor
//! thread.
#![deny(unsafe_code)]

pub mod backend;
pub mod config;
pub mod engine;
pub mod permission;

#[cfg(target_os = "macos")]
pub use backend::MacOsPbcopyBackend;
#[cfg(target_os = "windows")]
pub use backend::WindowsClipboardBackend;
pub use backend::{ClipboardBackend, MemoryBackend, PlatformBackend, UnsupportedBackend};
pub use config::SyncConfig;
pub use engine::{ApplyOutcome, ClipboardSync, Clock, ManualClock, SyncStats, SystemClock};
pub use permission::ClipboardPermission;
