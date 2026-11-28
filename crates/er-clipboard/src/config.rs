//! Clipboard sync configuration.

use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_proto::clipboard::MAX_TEXT_BYTES;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct SyncConfig {
    /// How often the local clipboard is polled.
    pub poll_interval: Duration,
    /// Master switch.
    pub enabled: bool,
    /// Text-only switch (V1 has no other formats, so this gates everything).
    pub text_enabled: bool,
    /// Local copy of the protocol limit; may be lowered per device.
    pub max_text_bytes: usize,
    /// Ceiling for the exponential failure backoff.
    pub max_backoff: Duration,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_millis(500),
            enabled: true,
            text_enabled: true,
            max_text_bytes: MAX_TEXT_BYTES,
            max_backoff: Duration::from_secs(30),
        }
    }
}

impl SyncConfig {
    pub(crate) fn validate(&self) -> Result<()> {
        if self.poll_interval.is_zero() {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "clipboard poll interval must be non-zero",
            ));
        }
        if self.max_text_bytes == 0 || self.max_text_bytes > MAX_TEXT_BYTES {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                format!("clipboard text limit must be 1..={MAX_TEXT_BYTES} bytes"),
            ));
        }
        if self.max_backoff < self.poll_interval {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "clipboard backoff ceiling must not be shorter than the poll interval",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        assert!(SyncConfig::default().validate().is_ok());
    }

    #[test]
    fn zero_poll_interval_is_rejected() {
        let config = SyncConfig {
            poll_interval: Duration::ZERO,
            ..SyncConfig::default()
        };
        assert_eq!(
            config.validate().expect_err("invalid").code,
            ErrorCode::ConfigInvalid
        );
    }

    #[test]
    fn text_limit_is_bounded() {
        let too_big = SyncConfig {
            max_text_bytes: MAX_TEXT_BYTES + 1,
            ..SyncConfig::default()
        };
        assert!(too_big.validate().is_err());
        let zero = SyncConfig {
            max_text_bytes: 0,
            ..SyncConfig::default()
        };
        assert!(zero.validate().is_err());
        let fine = SyncConfig {
            max_text_bytes: 1024,
            ..SyncConfig::default()
        };
        assert!(fine.validate().is_ok());
    }

    #[test]
    fn backoff_must_cover_the_poll_interval() {
        let config = SyncConfig {
            poll_interval: Duration::from_secs(2),
            max_backoff: Duration::from_secs(1),
            ..SyncConfig::default()
        };
        assert!(config.validate().is_err());
    }
}
