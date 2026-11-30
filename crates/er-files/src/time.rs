//! Clock helpers.
//!
//! Wall-clock timestamps are only used for journal provenance and for the
//! modification-time field of an offer; all transfer timing uses
//! [`tokio::time::Instant`] so that tests can run on a virtual clock.

use std::time::UNIX_EPOCH;

/// Milliseconds since the Unix epoch.
///
/// 唯一实现在 [`er_core::time::now_ms`]（R6）。
pub fn now_ms() -> i64 {
    er_core::time::now_ms()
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
