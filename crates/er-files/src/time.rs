//! Clock helpers.
//!
//! Wall-clock timestamps are only used for journal provenance and for the
//! modification-time field of an offer; all transfer timing uses
//! [`tokio::time::Instant`] so that tests can run on a virtual clock.

use std::time::{SystemTime, UNIX_EPOCH};

/// Milliseconds since the Unix epoch, saturating at 0 on clock skew.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Modification time of a file in milliseconds since the Unix epoch (0 if the
/// platform or filesystem does not expose one).
pub fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
