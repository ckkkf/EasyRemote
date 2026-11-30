//! Receiving side of a file transfer.
//!
//! The receiver is the security-sensitive half: it decides where bytes land,
//! how long they may take, how much disk they may consume, and whether the
//! finished file is really the file that was offered. The pipeline is:
//!
//! offer -> sanitise name + relative dir -> conflict plan -> resume probe ->
//! accept -> chunk loop (journal every \`journal_interval\`) -> digest the
//! published bytes -> atomic rename -> verified.
//!
//! Failure handling is deliberately split:
//! * explicit cancel deletes the partial file and journal;
//! * disconnect / idle timeout keeps both, so a later offer resumes;
//! * digest mismatch moves the partial file to a quarantine directory and keeps
//!   it as evidence before reporting ER-6007.

use crate::channel;
use crate::chunk::{self, FileFrame};
use crate::error::{self, aborted, io_error, path_invalid, too_large};
use crate::events::{EventSink, SessionFlow, TransferEvent};
use crate::hash;
use crate::journal::{self, Journal, JournalStore};
use crate::path;
use crate::WORK_DIR;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::TransferId;
use er_proto::file::{ConflictPolicy, FileMessage, FileOffer, MAX_CHUNK_LEN};
use er_proto::Frame;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::fs::OpenOptions;
use tokio::io::{AsyncSeekExt, AsyncWriteExt, SeekFrom};
use tokio::sync::{mpsc, oneshot, OwnedSemaphorePermit, Semaphore};

/// Default ceiling for a single incoming file (16 GiB).
pub const DEFAULT_MAX_FILE_SIZE: u64 = 16 * 1024 * 1024 * 1024;
/// Default durable journal cadence.
pub const DEFAULT_JOURNAL_INTERVAL: u64 = 1024 * 1024;
/// Default progress cadence towards the sender.
pub const DEFAULT_PROGRESS_INTERVAL: u64 = 1024 * 1024;
/// Default negotiated chunk size.
pub const DEFAULT_CHUNK_SIZE: u32 = 256 * 1024;
/// Chunk strikes tolerated before the transfer is failed.
const MAX_STRIKES: u32 = 3;
/// Rename attempts before giving up on finding a free name.
const MAX_RENAME_ATTEMPTS: u32 = 10_000;

/// A pending "what should I do with this existing file?" question delivered to
/// the UI. The receiver waits up to \`ask_timeout\` and falls back when the
/// answer never arrives.
#[derive(Debug)]
pub struct ConflictQuery {
    pub offer: FileOffer,
    pub existing: PathBuf,
    pub reply: oneshot::Sender<ConflictPolicy>,
}

#[derive(Debug, Clone)]
pub struct ReceiverConfig {
    pub root: PathBuf,
    pub max_file_size: u64,
    /// Chunk size requested in the accept message.
    pub chunk_size: u32,
    pub journal_interval: u64,
    pub progress_interval: u64,
    /// How long the chunk loop may stay silent before failing the transfer.
    pub idle_timeout: Duration,
    /// Per-frame send timeout.
    pub send_timeout: Duration,
    /// How long an offer may wait for a concurrency permit.
    pub queue_timeout: Duration,
    /// Maximum concurrent transfers through one receiver instance.
    pub max_concurrent: usize,
    /// Overwrite is downgraded to rename unless this is explicitly enabled.
    pub allow_overwrite: bool,
    pub ask_fallback: ConflictPolicy,
    pub ask_timeout: Duration,
    pub ask_resolver: Option<mpsc::Sender<ConflictQuery>>,
    /// Keep the partial file (and journal) after a non-cancel failure.
    pub keep_partial_on_error: bool,
}

impl ReceiverConfig {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            max_file_size: DEFAULT_MAX_FILE_SIZE,
            chunk_size: DEFAULT_CHUNK_SIZE,
            journal_interval: DEFAULT_JOURNAL_INTERVAL,
            progress_interval: DEFAULT_PROGRESS_INTERVAL,
            idle_timeout: Duration::from_secs(30),
            send_timeout: Duration::from_secs(30),
            queue_timeout: Duration::from_secs(30),
            max_concurrent: 4,
            allow_overwrite: false,
            ask_fallback: ConflictPolicy::Skip,
            ask_timeout: Duration::from_secs(30),
            ask_resolver: None,
            keep_partial_on_error: true,
        }
    }

    fn validate(&self) -> Result<()> {
        if self.chunk_size < 1024 || self.chunk_size as usize > MAX_CHUNK_LEN {
            return Err(error::invalid_offer("receiver chunk size out of range"));
        }
        if self.journal_interval == 0 || self.progress_interval == 0 {
            return Err(error::invalid_offer(
                "journal/progress intervals must be non-zero",
            ));
        }
        if self.idle_timeout.is_zero()
            || self.send_timeout.is_zero()
            || self.queue_timeout.is_zero()
        {
            return Err(error::invalid_offer("timeouts must be non-zero"));
        }
        if self.max_file_size == 0 {
            return Err(error::invalid_offer("max file size must be non-zero"));
        }
        if matches!(self.ask_fallback, ConflictPolicy::Ask) {
            return Err(error::invalid_offer(
                "ask fallback must be a concrete policy",
            ));
        }
        Ok(())
    }
}

struct Shared {
    root: PathBuf,
    tmp_dir: PathBuf,
    quarantine_dir: PathBuf,
    journals: JournalStore,
    permits: Arc<Semaphore>,
    reserved: Mutex<HashSet<PathBuf>>,
}

/// A destination name reserved for an in-flight transfer.
struct Reservation {
    shared: Arc<Shared>,
    path: PathBuf,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if let Ok(mut set) = self.shared.reserved.lock() {
            set.remove(&self.path);
        }
    }
}

impl std::fmt::Debug for Reservation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reservation")
            .field("path", &self.path)
            .finish()
    }
}

#[derive(Debug)]
struct Incoming {
    offer: FileOffer,
    dest: PathBuf,
    part: PathBuf,
    file: tokio::fs::File,
    journal: Journal,
    hasher: Sha256,
    expected: u64,
    last_journal: u64,
    last_progress: u64,
    strikes: u32,
    policy: ConflictPolicy,
    /// Held for the lifetime of the transfer so the chosen name stays ours.
    _reservation: Option<Reservation>,
    _permit: OwnedSemaphorePermit,
}

/// Receiving service. Cloning shares the semaphore and the destination
/// reservations, which is what lets two session drivers run concurrently without
/// fighting over the same file name.
#[derive(Clone)]
pub struct FileReceiver {
    config: Arc<ReceiverConfig>,
    shared: Arc<Shared>,
}

/// 吸收一片数据之后怎么走。
enum ChunkOutcome {
    /// 继续等下一片。
    KeepGoing,
    /// 数据收齐了，去 finalize。
    Done,
    /// 直接结束本次传输（带一个会话级流向）。
    Stop(SessionFlow),
}

impl FileReceiver {
    pub async fn new(config: ReceiverConfig) -> Result<Self> {
        config.validate()?;
        tokio::fs::create_dir_all(&config.root)
            .await
            .map_err(|e| io_error("create receive root", e))?;
        let root = tokio::fs::canonicalize(&config.root)
            .await
            .map_err(|e| io_error("canonicalise receive root", e))?;
        let work = root.join(WORK_DIR);
        let tmp_dir = work.join("tmp");
        let quarantine_dir = work.join("quarantine");
        for dir in [&work, &tmp_dir, &quarantine_dir] {
            tokio::fs::create_dir_all(dir)
                .await
                .map_err(|e| io_error("create receive workspace", e))?;
        }
        let journals = JournalStore::new(&root);
        journals.ensure_dir().await?;
        let permits = Arc::new(Semaphore::new(config.max_concurrent));
        Ok(Self {
            config: Arc::new(config),
            shared: Arc::new(Shared {
                root,
                tmp_dir,
                quarantine_dir,
                journals,
                permits,
                reserved: Mutex::new(HashSet::new()),
            }),
        })
    }

    /// Canonical root every write is confined to.
    pub fn root(&self) -> &Path {
        &self.shared.root
    }

    pub fn journals(&self) -> &JournalStore {
        &self.shared.journals
    }

    /// Number of transfers currently holding a concurrency permit.
    pub fn active_transfers(&self) -> usize {
        self.config
            .max_concurrent
            .saturating_sub(self.shared.permits.available_permits())
    }

    /// Journalled transfers that can still be resumed.
    pub async fn pending_resumes(&self) -> Result<Vec<Journal>> {
        self.shared.journals.list().await
    }

    /// Drive every offer that arrives on the channel until it closes.
    pub async fn run(
        self,
        mut inbound: mpsc::Receiver<Frame>,
        outbound: mpsc::Sender<Frame>,
        events: mpsc::Sender<TransferEvent>,
    ) -> Result<()> {
        let sink = EventSink::new(events);
        loop {
            let frame = match inbound.recv().await {
                Some(frame) => frame,
                None => return Ok(()),
            };
            match chunk::decode_file_frame(&frame)? {
                FileFrame::Control(FileMessage::Offer(offer)) => {
                    let flow = self
                        .handle_offer(offer, &mut inbound, &outbound, &sink)
                        .await?;
                    if flow == SessionFlow::Stop {
                        return Ok(());
                    }
                }
                FileFrame::Control(FileMessage::Cancel { transfer_id, .. }) => {
                    tracing::debug!(%transfer_id, "cancel for an inactive transfer ignored");
                }
                FileFrame::Control(other) => {
                    tracing::debug!(?other, "file control without an active offer ignored");
                }
                FileFrame::Chunk { header, .. } => {
                    let message = FileMessage::Error {
                        transfer_id: header.transfer_id,
                        code: ErrorCode::FileChunkOutOfOrder.number(),
                        message: "no active transfer for this chunk".into(),
                    };
                    let _ =
                        channel::send_control(&outbound, &message, self.config.send_timeout).await;
                }
            }
        }
    }

    fn validate_offer(&self, offer: &FileOffer) -> Result<()> {
        if offer.size > self.config.max_file_size {
            return Err(too_large(format!(
                "offer of {} bytes exceeds the {} byte limit",
                offer.size, self.config.max_file_size
            )));
        }
        if !hash::is_sha256_hex(&offer.sha256) {
            return Err(error::invalid_offer(
                "offer digest is not 64 lowercase hex characters",
            ));
        }
        if offer.name.is_empty() {
            return Err(path_invalid("offer has no file name"));
        }
        Ok(())
    }

    async fn reject(
        &self,
        transfer_id: TransferId,
        err: &EasyRemoteError,
        outbound: &mpsc::Sender<Frame>,
        sink: &EventSink,
    ) {
        let message = FileMessage::Reject {
            transfer_id,
            code: err.code.number(),
            message: err.message.clone(),
        };
        let _ = channel::send_control(outbound, &message, self.config.send_timeout).await;
        sink.emit(TransferEvent::Failed {
            transfer_id,
            code: err.code,
            message: err.message.clone(),
            retryable: err.retryable(),
        })
        .await;
    }
}

mod flow;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        let config = ReceiverConfig::new(std::env::temp_dir());
        assert!(config.validate().is_ok());
        assert_eq!(config.max_concurrent, 4);
        assert!(!config.allow_overwrite);
    }

    #[test]
    fn ask_fallback_must_be_concrete() {
        let mut config = ReceiverConfig::new(std::env::temp_dir());
        config.ask_fallback = ConflictPolicy::Ask;
        assert!(config.validate().is_err());
    }

    #[test]
    fn zero_timeouts_are_rejected() {
        let mut config = ReceiverConfig::new(std::env::temp_dir());
        config.idle_timeout = Duration::ZERO;
        assert!(config.validate().is_err());
        config.idle_timeout = Duration::from_secs(1);
        config.chunk_size = 0;
        assert!(config.validate().is_err());
    }

    #[tokio::test]
    async fn root_is_created_and_canonicalised() {
        let root = std::env::temp_dir().join(format!(
            "er-files-recv-unit-{}-{}",
            std::process::id(),
            crate::time::now_ms()
        ));
        let receiver = FileReceiver::new(ReceiverConfig::new(&root))
            .await
            .expect("new");
        assert!(receiver.root().is_absolute());
        assert!(receiver.root().join(WORK_DIR).join("journal").is_dir());
        assert_eq!(receiver.active_transfers(), 0);
        tokio::fs::remove_dir_all(&root).await.expect("cleanup");
    }
}
