//! Clipboard synchronisation state machine.
//!
//! Loop suppression has two independent layers:
//!
//! 1. **origin tagging** — an update that comes back to the device that produced
//!    it is dropped before it touches the clipboard;
//! 2. **content digests** — after applying a remote update, the resulting local
//!    clipboard is recorded, so the next poll sees "no change" and does not emit
//!    the text back. A pending-echo string additionally absorbs backends that
//!    normalise text (pbcopy/pbpaste may add a trailing newline).
//!
//! Together they make A -> B -> A terminate: B applies A's text, B's poll is
//! suppressed, and even if it were not, A would drop its own origin.

use crate::backend::ClipboardBackend;
use crate::config::SyncConfig;
use crate::permission::ClipboardPermission;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::DeviceId;
use er_proto::clipboard::{ClipboardContent, ClipboardUpdate};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SyncStats {
    pub polls: u64,
    pub emitted: u64,
    pub applied: u64,
    pub suppressed: u64,
    pub duplicates: u64,
    pub echoes: u64,
    pub stale: u64,
    pub failures: u32,
}

/// What happened to an incoming update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// Written to the local clipboard.
    Applied,
    /// Same content as the last applied update; nothing to do.
    Duplicate,
    /// The update originated on this device; loop suppression.
    Echo,
    /// \`seq\` went backwards for that origin; rejected.
    OutOfOrder,
}

#[derive(Debug, Default)]
struct SyncState {
    seq: u64,
    last_local_digest: Option<[u8; 32]>,
    last_remote_digest: Option<[u8; 32]>,
    seen_seq: HashMap<DeviceId, u64>,
    /// Text most recently written by a remote update, used to absorb backends
    /// that normalise content (for example by appending a newline).
    pending_echo: Option<String>,
    failures: u32,
    stats: SyncStats,
    last_error: Option<(ErrorCode, String)>,
}

/// Text clipboard synchroniser for one device.
pub struct ClipboardSync<B: ClipboardBackend> {
    backend: Arc<B>,
    local_device: DeviceId,
    config: SyncConfig,
    permission: ClipboardPermission,
    enabled: AtomicBool,
    text_enabled: AtomicBool,
    state: Mutex<SyncState>,
}

impl<B: ClipboardBackend> std::fmt::Debug for ClipboardSync<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClipboardSync")
            .field("backend", &self.backend.name())
            .field("device", &self.local_device)
            .field("enabled", &self.enabled())
            .field("text_enabled", &self.text_enabled())
            .field("permission", &self.permission.allowed())
            .finish()
    }
}

impl<B: ClipboardBackend> ClipboardSync<B> {
    pub fn new(backend: B, local_device: DeviceId, config: SyncConfig) -> Result<Self> {
        config.validate()?;
        Ok(Self {
            backend: Arc::new(backend),
            local_device,
            enabled: AtomicBool::new(config.enabled),
            text_enabled: AtomicBool::new(config.text_enabled),
            config,
            permission: ClipboardPermission::default(),
            state: Mutex::new(SyncState::default()),
        })
    }

    /// Same as [\`Self::new\`] but grants remote-write permission up front (used by
    /// trusted fixtures, never by the default product path).
    pub fn with_permission(self, allowed: bool) -> Self {
        self.permission.set(allowed);
        self
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn local_device(&self) -> DeviceId {
        self.local_device
    }

    pub fn config(&self) -> &SyncConfig {
        &self.config
    }

    pub fn permission(&self) -> &ClipboardPermission {
        &self.permission
    }

    pub fn set_permission(&self, allowed: bool) {
        self.permission.set(allowed);
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::SeqCst);
    }

    pub fn text_enabled(&self) -> bool {
        self.text_enabled.load(Ordering::SeqCst)
    }

    pub fn set_text_enabled(&self, enabled: bool) {
        self.text_enabled.store(enabled, Ordering::SeqCst);
    }

    /// Last emitted sequence number (monotonic, starts at 1).
    pub fn seq(&self) -> u64 {
        self.lock().seq
    }

    pub fn stats(&self) -> SyncStats {
        self.lock().stats
    }

    pub fn last_error(&self) -> Option<EasyRemoteError> {
        self.lock()
            .last_error
            .clone()
            .map(|(code, message)| EasyRemoteError::new(code, message))
    }

    /// Current poll delay, including exponential failure backoff.
    pub fn poll_delay(&self) -> Duration {
        let failures = self.lock().failures.min(6);
        if failures == 0 {
            return self.config.poll_interval;
        }
        self.config
            .poll_interval
            .saturating_mul(1u32 << failures)
            .min(self.config.max_backoff)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SyncState> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn record_failure(&self, err: &EasyRemoteError) {
        let mut state = self.lock();
        state.failures = state.failures.saturating_add(1);
        state.stats.failures = state.failures;
        state.last_error = Some((err.code, err.message.clone()));
    }

    fn note_success(&self) {
        let mut state = self.lock();
        state.failures = 0;
        state.stats.failures = 0;
    }

    async fn blocking_read(&self) -> Result<Option<String>> {
        let backend = Arc::clone(&self.backend);
        tokio::task::spawn_blocking(move || backend.read_text())
            .await
            .map_err(|join| {
                EasyRemoteError::new(ErrorCode::InternalError, "clipboard read task failed")
                    .with_detail(join.to_string())
            })?
    }

    async fn blocking_write(&self, text: String) -> Result<()> {
        let backend = Arc::clone(&self.backend);
        tokio::task::spawn_blocking(move || backend.write_text(&text))
            .await
            .map_err(|join| {
                EasyRemoteError::new(ErrorCode::InternalError, "clipboard write task failed")
                    .with_detail(join.to_string())
            })?
    }

    /// Read the local clipboard through the blocking pool.
    pub async fn read_local(&self) -> Result<Option<String>> {
        match self.blocking_read().await {
            Ok(text) => {
                self.note_success();
                Ok(text)
            }
            Err(err) => {
                self.record_failure(&err);
                Err(err)
            }
        }
    }

    /// Write the local clipboard on behalf of the local user (clipboard history,
    /// for example). Remote writes must go through [\`Self::apply_remote\`].
    pub async fn write_local(&self, text: &str) -> Result<()> {
        self.validate_text(text)?;
        self.blocking_write(text.to_string()).await?;
        // The user produced new content: the next poll should emit it.
        self.lock().last_local_digest = None;
        Ok(())
    }

    fn validate_content(&self, content: &ClipboardContent) -> Result<()> {
        content.validate()?;
        if content.size_bytes() > self.config.max_text_bytes {
            return Err(EasyRemoteError::new(
                ErrorCode::ClipboardPayloadTooLarge,
                format!(
                    "clipboard text is {} bytes, local limit is {}",
                    content.size_bytes(),
                    self.config.max_text_bytes
                ),
            ));
        }
        Ok(())
    }

    fn validate_text(&self, text: &str) -> Result<()> {
        self.validate_content(&ClipboardContent::Text {
            text: text.to_string(),
        })
    }

    /// Poll the local clipboard once. Returns \`Some(update)\` only when the
    /// content is new and not an echo of a remote write.
    pub async fn poll_once(&self) -> Result<Option<ClipboardUpdate>> {
        if !self.enabled() || !self.text_enabled() {
            return Ok(None);
        }
        let text = match self.blocking_read().await {
            Ok(Some(text)) => text,
            Ok(None) => {
                self.note_success();
                return Ok(None);
            }
            Err(err) => {
                self.record_failure(&err);
                return Err(err);
            }
        };
        let content = ClipboardContent::Text { text: text.clone() };
        if let Err(err) = self.validate_content(&content) {
            self.record_failure(&err);
            return Err(err);
        }
        let digest = content.digest();

        let assigned_seq = {
            let mut state = self.lock();
            state.stats.polls += 1;
            if state.last_local_digest == Some(digest) {
                state.stats.suppressed += 1;
                None
            } else if state
                .pending_echo
                .as_deref()
                .map(|pending| same_text(pending, &text))
                .unwrap_or(false)
            {
                // The change we are seeing is the write we performed while
                // applying a remote update (possibly normalised by the
                // backend).
                state.pending_echo = None;
                state.last_local_digest = Some(digest);
                state.stats.suppressed += 1;
                None
            } else {
                state.pending_echo = None;
                state.last_local_digest = Some(digest);
                state.seq += 1;
                state.stats.emitted += 1;
                Some(state.seq)
            }
        };
        self.note_success();
        match assigned_seq {
            Some(seq) => Ok(Some(ClipboardUpdate::new(seq, self.local_device, content)?)),
            None => Ok(None),
        }
    }

    /// Apply an update that arrived from a peer.
    pub async fn apply_remote(&self, update: &ClipboardUpdate) -> Result<ApplyOutcome> {
        if !self.enabled() {
            return Err(EasyRemoteError::new(
                ErrorCode::ClipboardSyncDisabled,
                "clipboard sync is disabled on this device",
            ));
        }
        if !self.text_enabled() {
            return Err(EasyRemoteError::new(
                ErrorCode::ClipboardSyncDisabled,
                "text clipboard sync is disabled on this device",
            ));
        }
        update.verify()?;
        self.validate_content(&update.content)?;
        // Receiving writes is the invasive direction: explicit consent required.
        self.permission.require()?;

        if update.origin == self.local_device {
            self.lock().stats.echoes += 1;
            return Ok(ApplyOutcome::Echo);
        }
        let digest = update.content.digest();
        {
            let mut state = self.lock();
            if state.last_remote_digest == Some(digest) {
                state.stats.duplicates += 1;
                return Ok(ApplyOutcome::Duplicate);
            }
            let seen = state.seen_seq.get(&update.origin).copied().unwrap_or(0);
            if update.seq <= seen {
                state.stats.stale += 1;
                return Ok(ApplyOutcome::OutOfOrder);
            }
        }

        let ClipboardContent::Text { text } = &update.content;
        if let Err(err) = self.blocking_write(text.clone()).await {
            self.record_failure(&err);
            return Err(err);
        }

        let mut state = self.lock();
        state.last_remote_digest = Some(digest);
        // Absorb the change this write just caused locally.
        state.last_local_digest = Some(digest);
        state.pending_echo = Some(text.clone());
        state.seen_seq.insert(update.origin, update.seq);
        state.stats.applied += 1;
        state.failures = 0;
        state.stats.failures = 0;
        Ok(ApplyOutcome::Applied)
    }

    /// Production loop: poll locally, deliver outbound updates, apply inbound
    /// ones, back off after failures.
    pub async fn run(
        self: Arc<Self>,
        outgoing: mpsc::Sender<ClipboardUpdate>,
        mut incoming: mpsc::Receiver<ClipboardUpdate>,
    ) -> Result<()> {
        let mut interval = tokio::time::interval(self.config.poll_interval);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // The first tick completes immediately; consume it so the first poll
        // happens after one interval.
        interval.tick().await;
        loop {
            tokio::select! {
                _ = interval.tick() => {
                    match self.poll_once().await {
                        Ok(Some(update)) => {
                            if outgoing.send(update).await.is_err() {
                                return Ok(());
                            }
                        }
                        Ok(None) => {}
                        Err(err) => {
                            tracing::warn!(
                                code = %err.code.token(),
                                "clipboard poll failed: {}",
                                err.message
                            );
                            let delay = self.poll_delay();
                            interval.reset_after(delay);
                        }
                    }
                }
                message = incoming.recv() => {
                    match message {
                        Some(update) => {
                            if let Err(err) = self.apply_remote(&update).await {
                                tracing::warn!(
                                    code = %err.code.token(),
                                    "clipboard update rejected: {}",
                                    err.message
                                );
                            }
                        }
                        None => return Ok(()),
                    }
                }
            }
        }
    }
}

/// Compare two clipboard payloads while ignoring line-ending differences and
/// trailing newlines added by a shell-based backend.
fn same_text(a: &str, b: &str) -> bool {
    fn normalise(text: &str) -> String {
        text.replace("\r\n", "\n")
            .replace('\r', "\n")
            .trim_end_matches('\n')
            .to_string()
    }
    normalise(a) == normalise(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::MemoryBackend;
    use er_proto::clipboard::ClipboardUpdate;

    fn sync_with(seed: Option<&str>) -> ClipboardSync<MemoryBackend> {
        let backend = MemoryBackend::new();
        if let Some(text) = seed {
            backend.seed(text);
        }
        let mut config = SyncConfig::default();
        config.poll_interval = Duration::from_millis(10);
        config.max_backoff = Duration::from_millis(500);
        ClipboardSync::new(backend, DeviceId::generate(), config).expect("sync")
    }

    fn remote_text(origin: DeviceId, seq: u64, text: &str) -> ClipboardUpdate {
        ClipboardUpdate::new(seq, origin, ClipboardContent::Text { text: text.into() })
            .expect("update")
    }

    #[tokio::test]
    async fn poll_emits_once_then_deduplicates() {
        let sync = sync_with(Some("hello"));
        let update = sync.poll_once().await.expect("poll").expect("new content");
        assert_eq!(update.seq, 1);
        assert_eq!(update.origin, sync.local_device());
        assert_eq!(
            update.content,
            ClipboardContent::Text {
                text: "hello".into()
            }
        );
        assert!(sync.poll_once().await.expect("poll").is_none());
        assert_eq!(sync.seq(), 1);
        assert_eq!(sync.stats().emitted, 1);
        assert!(sync.stats().suppressed >= 1);
    }

    #[tokio::test]
    async fn applying_remote_content_suppresses_the_echo() {
        let sync = sync_with(None);
        sync.set_permission(true);
        let origin = DeviceId::generate();
        let update = remote_text(origin, 7, "from peer");
        assert_eq!(
            sync.apply_remote(&update).await.expect("apply"),
            ApplyOutcome::Applied
        );
        assert_eq!(sync.backend().contents(), Some("from peer".into()));
        assert_eq!(sync.backend().write_count(), 1);
        // The resulting local change is ours, not a new outbound update.
        assert!(sync.poll_once().await.expect("poll").is_none());
        assert_eq!(sync.backend().write_count(), 1);
    }

    #[tokio::test]
    async fn backend_normalised_echo_is_suppressed() {
        let sync = sync_with(None);
        sync.set_permission(true);
        let update = remote_text(DeviceId::generate(), 1, "no newline");
        sync.apply_remote(&update).await.expect("apply");
        // Simulate pbcopy/pbpaste adding a trailing newline.
        sync.backend().seed("no newline\n");
        assert!(sync.poll_once().await.expect("poll").is_none());
    }

    #[tokio::test]
    async fn own_origin_is_dropped() {
        let sync = sync_with(Some("local"));
        sync.set_permission(true);
        let update = remote_text(sync.local_device(), 3, "boomerang");
        assert_eq!(
            sync.apply_remote(&update).await.expect("apply"),
            ApplyOutcome::Echo
        );
        assert_eq!(sync.backend().contents(), Some("local".into()));
        assert_eq!(sync.stats().echoes, 1);
    }

    #[tokio::test]
    async fn duplicate_remote_content_is_ignored() {
        let sync = sync_with(None);
        sync.set_permission(true);
        let origin = DeviceId::generate();
        assert_eq!(
            sync.apply_remote(&remote_text(origin, 1, "same"))
                .await
                .expect("apply"),
            ApplyOutcome::Applied
        );
        assert_eq!(
            sync.apply_remote(&remote_text(origin, 2, "same"))
                .await
                .expect("apply"),
            ApplyOutcome::Duplicate
        );
        assert_eq!(sync.backend().write_count(), 1);
        assert_eq!(sync.stats().duplicates, 1);
    }

    #[tokio::test]
    async fn stale_sequence_is_rejected() {
        let sync = sync_with(None);
        sync.set_permission(true);
        let origin = DeviceId::generate();
        sync.apply_remote(&remote_text(origin, 5, "first"))
            .await
            .expect("apply");
        let outcome = sync
            .apply_remote(&remote_text(origin, 3, "older"))
            .await
            .expect("apply");
        assert_eq!(outcome, ApplyOutcome::OutOfOrder);
        assert_eq!(sync.backend().contents(), Some("first".into()));
        assert_eq!(sync.stats().stale, 1);
    }

    #[tokio::test]
    async fn remote_writes_are_denied_without_permission() {
        let sync = sync_with(Some("keep"));
        let update = remote_text(DeviceId::generate(), 1, "intrusion");
        let err = sync.apply_remote(&update).await.expect_err("denied");
        assert_eq!(err.code, ErrorCode::ClipboardPermissionDenied);
        assert_eq!(sync.backend().contents(), Some("keep".into()));
        assert_eq!(sync.backend().write_count(), 0);

        sync.set_permission(true);
        assert_eq!(
            sync.apply_remote(&update).await.expect("apply"),
            ApplyOutcome::Applied
        );
    }

    #[tokio::test]
    async fn switches_gate_both_directions() {
        let sync = sync_with(Some("local"));
        sync.set_permission(true);
        let update = remote_text(DeviceId::generate(), 1, "remote");

        sync.set_enabled(false);
        assert!(sync.poll_once().await.expect("poll").is_none());
        assert_eq!(
            sync.apply_remote(&update).await.expect_err("disabled").code,
            ErrorCode::ClipboardSyncDisabled
        );

        sync.set_enabled(true);
        sync.set_text_enabled(false);
        assert!(sync.poll_once().await.expect("poll").is_none());
        assert_eq!(
            sync.apply_remote(&update)
                .await
                .expect_err("text disabled")
                .code,
            ErrorCode::ClipboardSyncDisabled
        );

        sync.set_text_enabled(true);
        assert_eq!(
            sync.apply_remote(&update).await.expect("apply"),
            ApplyOutcome::Applied
        );
    }

    #[tokio::test]
    async fn oversize_content_is_rejected_in_both_directions() {
        let backend = MemoryBackend::new();
        backend.seed(&"x".repeat(128));
        let mut config = SyncConfig::default();
        config.poll_interval = Duration::from_millis(10);
        config.max_text_bytes = 16;
        config.max_backoff = Duration::from_millis(200);
        let sync = ClipboardSync::new(backend, DeviceId::generate(), config).expect("sync");

        let err = sync.poll_once().await.expect_err("too large");
        assert_eq!(err.code, ErrorCode::ClipboardPayloadTooLarge);

        sync.set_permission(true);
        let update = remote_text(DeviceId::generate(), 1, &"y".repeat(32));
        let err = sync.apply_remote(&update).await.expect_err("too large");
        assert_eq!(err.code, ErrorCode::ClipboardPayloadTooLarge);
        assert_eq!(sync.backend().contents(), Some("x".repeat(128)));
    }

    #[tokio::test]
    async fn failures_back_off_exponentially_and_reset() {
        let sync = sync_with(None);
        sync.set_permission(true);
        let base = sync.config().poll_interval;
        assert_eq!(sync.poll_delay(), base);

        sync.backend().fail_next_writes(1);
        let update = remote_text(DeviceId::generate(), 1, "will fail");
        let err = sync.apply_remote(&update).await.expect_err("write fails");
        assert_eq!(err.code, ErrorCode::InternalError);
        let after_one = sync.poll_delay();
        assert!(after_one > base, "{after_one:?} must exceed {base:?}");

        sync.backend().fail_next_writes(1);
        let _ = sync.apply_remote(&update).await;
        assert!(sync.poll_delay() > after_one);

        // A successful apply resets the backoff.
        assert_eq!(
            sync.apply_remote(&update).await.expect("apply"),
            ApplyOutcome::Applied
        );
        assert_eq!(sync.poll_delay(), base);
        assert_eq!(sync.stats().failures, 0);
    }

    #[tokio::test]
    async fn tampered_update_is_rejected() {
        let sync = sync_with(None);
        sync.set_permission(true);
        let mut update = remote_text(DeviceId::generate(), 1, "genuine");
        update.content = ClipboardContent::Text {
            text: "swapped".into(),
        };
        let err = sync
            .apply_remote(&update)
            .await
            .expect_err("digest mismatch");
        assert_eq!(err.code, ErrorCode::ClipboardUnsupportedFormat);
        assert_eq!(sync.backend().write_count(), 0);
    }

    #[tokio::test]
    async fn local_writes_are_emitted_on_the_next_poll() {
        let sync = sync_with(None);
        sync.write_local("typed by the user").await.expect("write");
        let update = sync.poll_once().await.expect("poll").expect("emitted");
        assert_eq!(
            update.content,
            ClipboardContent::Text {
                text: "typed by the user".into()
            }
        );
        assert_eq!(update.seq, 1);
    }

    #[test]
    fn line_ending_normalisation_matches() {
        assert!(same_text("a\r\nb", "a\nb"));
        assert!(same_text("line\n", "line"));
        assert!(!same_text("line", "lin"));
    }
}
