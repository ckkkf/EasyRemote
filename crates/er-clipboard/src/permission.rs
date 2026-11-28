//! Remote clipboard write permission.
//!
//! Receiving text into the local clipboard is the invasive direction: it can
//! silently replace what the user was about to paste. It therefore stays off
//! until the user answers a permission prompt, independently of the sync
//! switches.

use er_core::error::{EasyRemoteError, ErrorCode, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Clones share the same flag, so the UI and the sync engine always agree.
#[derive(Debug, Clone)]
pub struct ClipboardPermission {
    allowed: Arc<AtomicBool>,
}

impl ClipboardPermission {
    /// Default is deny.
    pub fn new(allowed: bool) -> Self {
        Self {
            allowed: Arc::new(AtomicBool::new(allowed)),
        }
    }

    pub fn allowed(&self) -> bool {
        self.allowed.load(Ordering::SeqCst)
    }

    /// Called from the UI once the user grants or revokes permission.
    pub fn set(&self, allowed: bool) {
        self.allowed.store(allowed, Ordering::SeqCst);
    }

    /// Gate for every remote-originated write.
    pub fn require(&self) -> Result<()> {
        if self.allowed() {
            Ok(())
        } else {
            Err(EasyRemoteError::new(
                ErrorCode::ClipboardPermissionDenied,
                "remote clipboard writes require explicit permission",
            ))
        }
    }
}

impl Default for ClipboardPermission {
    fn default() -> Self {
        Self::new(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denies_by_default() {
        let permission = ClipboardPermission::default();
        assert!(!permission.allowed());
        assert_eq!(
            permission.require().expect_err("denied").code,
            ErrorCode::ClipboardPermissionDenied
        );
    }

    #[test]
    fn grant_and_revoke() {
        let permission = ClipboardPermission::default();
        permission.set(true);
        assert!(permission.require().is_ok());
        permission.set(false);
        assert!(permission.require().is_err());
    }

    #[test]
    fn clones_share_the_state() {
        let permission = ClipboardPermission::default();
        let clone = permission.clone();
        permission.set(true);
        assert!(clone.allowed());
    }
}
