//! Clipboard synchronisation state machine.
//!
//! Loop suppression has three independent layers:
//!
//! 1. **origin tagging** — an update that comes back to the device that produced
//!    it is dropped before it touches the clipboard;
//! 2. **expected local changes** — before a remote update is written, its digest
//!    (and its line-ending-normalised text) is registered with an expiry. The
//!    watcher polls the OS clipboard on its own task, so it can observe the
//!    write *before* [`ClipboardSync::apply_remote`] has updated its state: the
//!    registration happens first, and it survives more than one read-back
//!    (including the byte the backend normalised). Entries are purged once the
//!    configured window expires, so memory stays bounded and a genuinely new
//!    copy is never absorbed;
//! 3. **content digests** — after applying a remote update the resulting local
//!    digest is recorded, so the steady state ("nothing changed") does not emit.
//!
//! Together they make A -> B -> A terminate: B applies A's text, B's watcher
//! sees the expected digest and stays silent, and even if it did emit, A would
//! drop its own origin. The window is measured on an injectable [`Clock`], so
//! the behaviour is tested by moving time, never by sleeping and guessing.

use crate::backend::ClipboardBackend;
use crate::config::SyncConfig;
use crate::permission::ClipboardPermission;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::DeviceId;
use er_proto::clipboard::{ClipboardContent, ClipboardUpdate};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// Upper bound on remembered expected changes. Applying more remote updates in
/// one window than this keeps memory flat; the oldest entry is forgotten.
const MAX_EXPECTED_CHANGES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SyncStats {
    pub polls: u64,
    pub emitted: u64,
    pub applied: u64,
    /// Polls that did not emit: digest de-duplication plus echo absorption.
    pub suppressed: u64,
    pub duplicates: u64,
    pub echoes: u64,
    pub stale: u64,
    pub failures: u32,
    /// Expected local changes registered after applying a remote update.
    pub expected_registered: u64,
    /// Polls absorbed by an expected change (the echo we predicted).
    pub expected_matched: u64,
    /// Expected changes dropped after their window expired.
    pub expected_expired: u64,
}

/// Monotonic clock used for the echo-suppression window.
///
/// The trait exists so tests advance time explicitly instead of sleeping and
/// hoping the OS read-back lands inside a guessed interval.
pub trait Clock: Send + Sync + 'static {
    /// Milliseconds since an arbitrary but fixed epoch.
    fn now_ms(&self) -> u64;
}

/// Wall-clock implementation bound to the moment the engine was created.
#[derive(Debug)]
pub struct SystemClock {
    start: Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }
}

/// Clock that only moves when a test moves it.
#[derive(Debug, Default)]
pub struct ManualClock {
    now_ms: AtomicU64,
}

impl ManualClock {
    pub fn new() -> Self {
        Self::default()
    }

    /// Move time forward.
    pub fn advance(&self, by: Duration) {
        let delta = by.as_millis() as u64;
        self.now_ms.fetch_add(delta, Ordering::SeqCst);
    }

    /// Jump to an absolute reading.
    pub fn set(&self, now_ms: u64) {
        self.now_ms.store(now_ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> u64 {
        self.now_ms.load(Ordering::SeqCst)
    }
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

/// One local clipboard change we caused ourselves by applying a remote update.
#[derive(Debug, Clone)]
struct ExpectedChange {
    /// Digest of the exact text handed to the backend.
    digest: [u8; 32],
    /// The same text, compared after line-ending normalisation, so a backend
    /// that appends a newline (pbcopy, PowerShell) still matches.
    text: String,
    origin: DeviceId,
    registered_ms: u64,
    expires_ms: u64,
}

#[derive(Debug, Default)]
struct SyncState {
    seq: u64,
    last_local_digest: Option<[u8; 32]>,
    last_remote_digest: Option<[u8; 32]>,
    seen_seq: HashMap<DeviceId, u64>,
    /// Local changes predicted to appear when the OS clipboard is read back.
    expected: VecDeque<ExpectedChange>,
    failures: u32,
    stats: SyncStats,
    last_error: Option<(ErrorCode, String)>,
}

impl SyncState {
    fn expire_expected(&mut self, now_ms: u64) {
        let before = self.expected.len();
        self.expected.retain(|change| change.expires_ms > now_ms);
        let expired = (before - self.expected.len()) as u64;
        if expired > 0 {
            self.stats.expected_expired += expired;
        }
    }

    fn register_expected(&mut self, change: ExpectedChange) {
        while self.expected.len() >= MAX_EXPECTED_CHANGES {
            self.expected.pop_front();
        }
        self.expected.push_back(change);
    }

    /// Remove and return the expectation matching a clipboard read.
    fn take_expected(&mut self, digest: [u8; 32], text: &str) -> Option<ExpectedChange> {
        let index = self
            .expected
            .iter()
            .position(|change| change.digest == digest || same_text(&change.text, text))?;
        self.expected.remove(index)
    }

    fn forget_expected(&mut self, digest: [u8; 32]) -> bool {
        let before = self.expected.len();
        self.expected.retain(|change| change.digest != digest);
        self.expected.len() != before
    }
}

/// Text clipboard synchroniser for one device.
pub struct ClipboardSync<B: ClipboardBackend> {
    backend: Arc<B>,
    local_device: DeviceId,
    config: SyncConfig,
    permission: ClipboardPermission,
    enabled: AtomicBool,
    text_enabled: AtomicBool,
    clock: Arc<dyn Clock>,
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
            clock: Arc::new(SystemClock::new()),
            state: Mutex::new(SyncState::default()),
        })
    }

    /// Same as [\`Self::new\`] but grants remote-write permission up front (used by
    /// trusted fixtures, never by the default product path).
    pub fn with_permission(self, allowed: bool) -> Self {
        self.permission.set(allowed);
        self
    }

    /// Replace the clock that measures the echo-suppression window.
    ///
    /// Tests move a [`ManualClock`] instead of sleeping: the window behaviour is
    /// a state machine, not a timing guess.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Number of expected local changes still inside their window.
    pub fn expected_changes(&self) -> usize {
        self.lock().expected.len()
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
        let mut state = self.lock();
        // The user produced new content: the next poll should emit it. Any
        // expectation left over from a remote update is void now - an explicit
        // local write is authoritative.
        state.last_local_digest = None;
        state.expected.clear();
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
        let now_ms = self.clock.now_ms();

        let assigned_seq = {
            let mut state = self.lock();
            state.stats.polls += 1;
            state.expire_expected(now_ms);
            if let Some(change) = state.take_expected(digest, &text) {
                // This read is the write we performed while applying a remote
                // update. The expectation is registered before the write, so a
                // watcher that runs concurrently with apply_remote still sees it.
                if change.digest != digest {
                    // The backend normalised the bytes (a trailing newline, for
                    // example). Absorb the exact form as well so a second
                    // read-back of the same write is not emitted either.
                    state.register_expected(ExpectedChange {
                        digest,
                        text: text.clone(),
                        origin: change.origin,
                        registered_ms: now_ms,
                        expires_ms: change.expires_ms,
                    });
                }
                state.last_local_digest = Some(digest);
                state.stats.suppressed += 1;
                state.stats.expected_matched += 1;
                tracing::debug!(
                    origin = %change.origin,
                    "clipboard poll matched an expected local change; not emitting"
                );
                None
            } else if state.last_local_digest == Some(digest) {
                state.stats.suppressed += 1;
                None
            } else {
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
        // Register the expected local change *before* touching the OS clipboard:
        // the watcher polls on its own task, so the read-back can reach it while
        // this write is still in flight. Registering afterwards left exactly
        // that window open, and the watcher re-sent the peer's own text.
        let now_ms = self.clock.now_ms();
        let window_ms = self.config.echo_window.as_millis().max(1) as u64;
        {
            let mut state = self.lock();
            state.expire_expected(now_ms);
            state.register_expected(ExpectedChange {
                digest,
                text: text.clone(),
                origin: update.origin,
                registered_ms: now_ms,
                expires_ms: now_ms.saturating_add(window_ms),
            });
            state.stats.expected_registered += 1;
        }

        if let Err(err) = self.blocking_write(text.clone()).await {
            // Nothing changed locally, so there is no echo to absorb.
            let mut state = self.lock();
            state.forget_expected(digest);
            state.stats.expected_registered = state.stats.expected_registered.saturating_sub(1);
            drop(state);
            self.record_failure(&err);
            return Err(err);
        }

        let mut state = self.lock();
        state.last_remote_digest = Some(digest);
        // Steady state: the clipboard now holds this digest.
        state.last_local_digest = Some(digest);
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

    // --- echo-suppression window -------------------------------------------
    //
    // Time is measured on an injected ManualClock: every case below states the
    // exact moment it observes the clipboard at, so nothing depends on sleeps.

    fn sync_with_clock(seed: Option<&str>) -> (ClipboardSync<MemoryBackend>, Arc<ManualClock>) {
        let clock = Arc::new(ManualClock::new());
        let sync = sync_with(seed).with_clock(Arc::clone(&clock) as Arc<dyn Clock>);
        (sync, clock)
    }

    #[tokio::test]
    async fn expected_change_absorbs_the_readback_once_without_emitting() {
        let (sync, _clock) = sync_with_clock(None);
        sync.set_permission(true);
        let origin = DeviceId::generate();
        assert_eq!(
            sync.apply_remote(&remote_text(origin, 1, "remote text"))
                .await
                .expect("apply"),
            ApplyOutcome::Applied
        );
        assert_eq!(sync.expected_changes(), 1);

        // The watcher reads the write apply_remote just performed.
        assert!(sync.poll_once().await.expect("poll").is_none());
        assert_eq!(sync.stats().emitted, 0);
        assert_eq!(sync.stats().expected_matched, 1);
        assert_eq!(sync.stats().suppressed, 1);
        assert_eq!(sync.backend().write_count(), 1);

        // A second read of the same content is steady state, still silent.
        assert!(sync.poll_once().await.expect("poll").is_none());
        assert_eq!(sync.stats().emitted, 0);
    }

    #[tokio::test]
    async fn local_change_after_a_remote_apply_is_emitted() {
        let (sync, _clock) = sync_with_clock(None);
        sync.set_permission(true);
        sync.apply_remote(&remote_text(DeviceId::generate(), 1, "from peer"))
            .await
            .expect("apply");
        assert!(sync.poll_once().await.expect("poll").is_none());

        // The user copies something else.
        sync.backend().seed("typed locally");
        let update = sync
            .poll_once()
            .await
            .expect("poll")
            .expect("local change must be emitted");
        assert_eq!(
            update.content,
            ClipboardContent::Text {
                text: "typed locally".into()
            }
        );
        assert_eq!(update.seq, 1);
        assert_eq!(update.origin, sync.local_device());
        assert_eq!(sync.stats().emitted, 1);
    }

    #[tokio::test]
    async fn consecutive_remote_updates_are_all_absorbed() {
        let (sync, _clock) = sync_with_clock(None);
        sync.set_permission(true);
        let origin = DeviceId::generate();
        for (seq, text) in [(1, "first"), (2, "second"), (3, "third")] {
            assert_eq!(
                sync.apply_remote(&remote_text(origin, seq, text))
                    .await
                    .expect("apply"),
                ApplyOutcome::Applied
            );
            // Watch the clipboard after every single apply.
            assert!(
                sync.poll_once().await.expect("poll").is_none(),
                "the read-back of {text} must not be emitted"
            );
        }
        assert_eq!(sync.stats().applied, 3);
        assert_eq!(sync.stats().expected_matched, 3);
        assert_eq!(sync.stats().emitted, 0);
        // Every expectation was consumed by its read-back.
        assert_eq!(sync.expected_changes(), 0);

        // The next genuinely local content still goes out.
        sync.backend().seed("after the burst");
        assert!(sync.poll_once().await.expect("poll").is_some());
    }

    #[tokio::test]
    async fn expired_window_is_purged_and_new_content_still_flows() {
        let (sync, clock) = sync_with_clock(None);
        sync.set_permission(true);
        sync.apply_remote(&remote_text(DeviceId::generate(), 1, "remote"))
            .await
            .expect("apply");
        assert_eq!(sync.expected_changes(), 1);

        // The read-back never arrived; the window expires.
        clock.advance(sync.config().echo_window + Duration::from_millis(1));
        sync.backend().seed("fresh local copy");
        let update = sync
            .poll_once()
            .await
            .expect("poll")
            .expect("new content is emitted after the window");
        assert_eq!(
            update.content,
            ClipboardContent::Text {
                text: "fresh local copy".into()
            }
        );
        let stats = sync.stats();
        assert_eq!(stats.expected_expired, 1);
        assert_eq!(stats.expected_matched, 0);
        assert_eq!(stats.emitted, 1);
        assert_eq!(sync.expected_changes(), 0);
    }

    /// A backend that pauses inside write_text so the test can run the watcher
    /// while apply_remote is still in flight.
    struct HookedBackend {
        inner: MemoryBackend,
        entered: Mutex<Option<std::sync::mpsc::Sender<()>>>,
        proceed: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }

    impl HookedBackend {
        fn new() -> Self {
            Self {
                inner: MemoryBackend::new(),
                entered: Mutex::new(None),
                proceed: Mutex::new(None),
            }
        }

        fn hook(
            &self,
            entered: std::sync::mpsc::Sender<()>,
            proceed: std::sync::mpsc::Receiver<()>,
        ) {
            *self.entered.lock().unwrap() = Some(entered);
            *self.proceed.lock().unwrap() = Some(proceed);
        }
    }

    impl ClipboardBackend for HookedBackend {
        fn read_text(&self) -> Result<Option<String>> {
            self.inner.read_text()
        }

        fn write_text(&self, text: &str) -> Result<()> {
            self.inner.write_text(text)?;
            if let Some(entered) = self.entered.lock().unwrap().take() {
                let _ = entered.send(());
            }
            if let Some(proceed) = self.proceed.lock().unwrap().take() {
                let _ = proceed.recv_timeout(Duration::from_secs(5));
            }
            Ok(())
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn watcher_that_observes_the_write_before_the_state_update_is_suppressed() {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (proceed_tx, proceed_rx) = std::sync::mpsc::channel();
        let backend = Arc::new(HookedBackend::new());
        backend.hook(entered_tx, proceed_rx);

        let mut config = SyncConfig::default();
        config.poll_interval = Duration::from_millis(10);
        let sync = Arc::new(
            ClipboardSync::new(
                HookedBackendProbe(Arc::clone(&backend)),
                DeviceId::generate(),
                config,
            )
            .expect("sync")
            .with_permission(true),
        );

        let update = remote_text(DeviceId::generate(), 1, "peer text");
        let apply_task = {
            let sync = Arc::clone(&sync);
            tokio::spawn(async move { sync.apply_remote(&update).await })
        };

        // Wait until the OS write has happened but apply_remote has not returned.
        tokio::task::spawn_blocking(move || entered_rx.recv_timeout(Duration::from_secs(5)))
            .await
            .expect("join")
            .expect("the backend write must be reached");

        // This is exactly the cross-machine failure: the watcher reads the new
        // clipboard before apply_remote records its state.
        let observed = sync.poll_once().await.expect("poll");
        assert!(
            observed.is_none(),
            "the watcher re-sent the peer's own text: {observed:?}"
        );
        proceed_tx.send(()).expect("release the write");
        assert_eq!(
            apply_task.await.expect("join").expect("apply"),
            ApplyOutcome::Applied
        );
        assert_eq!(sync.stats().expected_matched, 1);
        assert_eq!(sync.stats().emitted, 0);
    }

    /// Adapter so the test can share one HookedBackend with the sync engine
    /// (the engine takes ownership of the backend value).
    struct HookedBackendProbe(Arc<HookedBackend>);

    impl ClipboardBackend for HookedBackendProbe {
        fn read_text(&self) -> Result<Option<String>> {
            self.0.read_text()
        }
        fn write_text(&self, text: &str) -> Result<()> {
            self.0.write_text(text)
        }
    }

    #[tokio::test]
    async fn counters_record_applied_and_suppressed() {
        let (sync, _clock) = sync_with_clock(Some("before"));
        sync.set_permission(true);
        // Seed the engine's view, then apply two remote updates.
        assert!(sync.poll_once().await.expect("poll").is_some());
        sync.apply_remote(&remote_text(DeviceId::generate(), 1, "one"))
            .await
            .expect("apply");
        assert!(sync.poll_once().await.expect("poll").is_none());
        sync.apply_remote(&remote_text(DeviceId::generate(), 1, "two"))
            .await
            .expect("apply");
        assert!(sync.poll_once().await.expect("poll").is_none());

        let stats = sync.stats();
        assert_eq!(stats.applied, 2);
        assert_eq!(stats.expected_registered, 2);
        assert_eq!(stats.expected_matched, 2);
        assert!(stats.suppressed >= 2);
        assert_eq!(stats.emitted, 1);
    }
}
