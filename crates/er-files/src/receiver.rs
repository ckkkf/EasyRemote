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

    async fn handle_offer(
        &self,
        offer: FileOffer,
        inbound: &mut mpsc::Receiver<Frame>,
        outbound: &mpsc::Sender<Frame>,
        sink: &EventSink,
    ) -> Result<SessionFlow> {
        let transfer_id = offer.transfer_id;
        if let Err(err) = self.validate_offer(&offer) {
            self.reject(transfer_id, &err, outbound, sink).await;
            return Ok(SessionFlow::Continue);
        }

        let dest = match path::prepare_destination(
            &self.shared.root,
            &offer.name,
            offer.relative_dir.as_deref(),
        )
        .await
        {
            Ok(dest) => dest,
            Err(err) => {
                self.reject(transfer_id, &err, outbound, sink).await;
                return Ok(SessionFlow::Continue);
            }
        };

        let plan = match self.plan_conflict(&offer, &dest).await {
            Ok(plan) => plan,
            Err(err) => {
                self.reject(transfer_id, &err, outbound, sink).await;
                return Ok(SessionFlow::Continue);
            }
        };
        let (reservation, policy) = match plan {
            Plan::Skip(existing) => {
                let message = FileMessage::Verified {
                    transfer_id,
                    path: existing.to_string_lossy().into_owned(),
                    bytes: 0,
                };
                if channel::send_control(outbound, &message, self.config.send_timeout)
                    .await
                    .is_err()
                {
                    // The peer is already gone; the skip still happened.
                    return Ok(SessionFlow::Stop);
                }
                sink.emit(TransferEvent::Completed {
                    transfer_id,
                    path: Some(existing),
                    bytes: 0,
                    sha256: offer.sha256.clone(),
                    resumed_from: 0,
                    skipped: true,
                })
                .await;
                return Ok(SessionFlow::Continue);
            }
            Plan::Write(reservation, policy) => (reservation, policy),
        };

        let permit = match tokio::time::timeout(
            self.config.queue_timeout,
            Arc::clone(&self.shared.permits).acquire_owned(),
        )
        .await
        {
            Ok(Ok(permit)) => permit,
            Ok(Err(_closed)) => {
                let err = EasyRemoteError::new(ErrorCode::InternalError, "receiver is shut down");
                self.reject(transfer_id, &err, outbound, sink).await;
                return Ok(SessionFlow::Continue);
            }
            Err(_elapsed) => {
                let err = aborted(format!(
                    "receiver busy: {:?} queue timeout elapsed",
                    self.config.queue_timeout
                ));
                self.reject(transfer_id, &err, outbound, sink).await;
                return Ok(SessionFlow::Continue);
            }
        };

        let mut incoming = match self
            .prepare_incoming(offer, policy, reservation, permit)
            .await
        {
            Ok(incoming) => incoming,
            Err(err) => {
                self.reject(transfer_id, &err, outbound, sink).await;
                return Ok(SessionFlow::Continue);
            }
        };

        let accept = FileMessage::Accept(er_proto::file::FileAccept {
            transfer_id,
            start_offset: incoming.expected,
            chunk_size: self.config.chunk_size,
        });
        if channel::send_control(outbound, &accept, self.config.send_timeout)
            .await
            .is_err()
        {
            // Nothing was written yet, so the working state can be dropped.
            self.discard_partial(&mut incoming).await;
            return Ok(SessionFlow::Stop);
        }
        sink.emit(TransferEvent::Progress {
            transfer_id,
            transferred: incoming.expected,
            total: incoming.offer.size,
        })
        .await;
        if incoming.expected > 0 {
            tracing::info!(
                offset = incoming.expected,
                "resuming transfer from journalled offset"
            );
        }

        self.receive_chunks(&mut incoming, inbound, outbound, sink)
            .await
    }

    async fn prepare_incoming(
        &self,
        offer: FileOffer,
        policy: ConflictPolicy,
        reservation: Reservation,
        permit: OwnedSemaphorePermit,
    ) -> Result<Incoming> {
        // The reservation already encodes the conflict decision, so it is the
        // single source of truth for the destination name.
        let dest = reservation.path.clone();
        // The sender's resume hint is advisory only: the local journal is the
        // single source of truth for how many bytes are actually on disk.
        tracing::debug!(
            hint = offer.resume_from,
            "sender resume hint (journal wins)"
        );
        let part_name = journal::part_file_name(offer.transfer_id);
        let part = self.shared.tmp_dir.join(&part_name);

        let mut start = 0u64;
        let mut hasher = Sha256::new();
        let mut base_journal: Option<Journal> = None;
        if let Some(existing) = self.shared.journals.load(offer.transfer_id).await? {
            if journal::matches_offer(&existing, &offer.sha256, offer.size, &part_name)
                && existing.offset <= offer.size
            {
                match hash::hash_prefix_with_state(&part, existing.offset).await {
                    Ok(state)
                        if state.bytes == existing.offset
                            && (existing.offset == 0 || state.digest == existing.prefix_digest) =>
                    {
                        start = existing.offset;
                        hasher = state.hasher;
                        base_journal = Some(existing);
                    }
                    Ok(_) => {
                        tracing::warn!("partial file does not match the journal, restarting");
                    }
                    Err(err) => {
                        tracing::warn!("cannot verify partial file: {}", err.message);
                    }
                }
            } else {
                tracing::warn!("journal does not describe the offered file, restarting");
            }
        }

        if start == 0 {
            match tokio::fs::remove_file(&part).await {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(io_error("discard stale partial file", err)),
            }
            let _ = self.shared.journals.remove(offer.transfer_id).await;
        }

        let file = open_part_file(&part, start).await?;
        let mut journal = Journal::new(offer.transfer_id, &offer.sha256, offer.size, &part_name);
        if let Some(existing) = base_journal {
            journal.created_ms = existing.created_ms;
            journal.record(start, existing.prefix_digest);
        }
        Ok(Incoming {
            offer,
            dest,
            part,
            file,
            journal,
            hasher,
            expected: start,
            last_journal: start,
            last_progress: start,
            strikes: 0,
            policy,
            _reservation: Some(reservation),
            _permit: permit,
        })
    }

    async fn receive_chunks(
        &self,
        incoming: &mut Incoming,
        inbound: &mut mpsc::Receiver<Frame>,
        outbound: &mpsc::Sender<Frame>,
        sink: &EventSink,
    ) -> Result<SessionFlow> {
        let transfer_id = incoming.offer.transfer_id;
        loop {
            let frame = match tokio::time::timeout(self.config.idle_timeout, inbound.recv()).await {
                Ok(Some(frame)) => frame,
                Ok(None) => {
                    return self
                        .disconnected(incoming, sink, "peer disconnected mid-transfer")
                        .await;
                }
                Err(_elapsed) => {
                    self.checkpoint_for_failure(incoming).await?;
                    sink.emit(TransferEvent::Failed {
                        transfer_id,
                        code: ErrorCode::FileTransferTimeout,
                        message: "receiver idle timeout elapsed".into(),
                        retryable: true,
                    })
                    .await;
                    return Ok(SessionFlow::Stop);
                }
            };

            match chunk::decode_file_frame(&frame)? {
                FileFrame::Control(FileMessage::Cancel { reason, .. }) => {
                    tracing::info!("sender cancelled the transfer: {reason}");
                    self.discard_partial(incoming).await;
                    sink.emit(TransferEvent::Cancelled {
                        transfer_id,
                        transferred: incoming.expected,
                    })
                    .await;
                    return Ok(SessionFlow::Continue);
                }
                FileFrame::Control(FileMessage::Error { code, message, .. }) => {
                    self.checkpoint_for_failure(incoming).await?;
                    sink.emit(TransferEvent::Failed {
                        transfer_id,
                        code: error::code_from_peer(code),
                        message,
                        retryable: error::code_from_peer(code).retryable(),
                    })
                    .await;
                    return Ok(SessionFlow::Continue);
                }
                FileFrame::Control(FileMessage::Offer(_)) => {
                    let message = FileMessage::Error {
                        transfer_id,
                        code: ErrorCode::FileTransferAborted.number(),
                        message: "a transfer is already active on this session".into(),
                    };
                    let _ =
                        channel::send_control(outbound, &message, self.config.send_timeout).await;
                }
                FileFrame::Control(_) => {
                    // Progress / Complete / Verified from the sender are not
                    // needed once the receiver owns the truth.
                }
                FileFrame::Chunk { header, body } => {
                    if header.transfer_id != transfer_id {
                        let message = FileMessage::Error {
                            transfer_id: header.transfer_id,
                            code: ErrorCode::FileChunkOutOfOrder.number(),
                            message: "chunk belongs to a different transfer".into(),
                        };
                        let _ = channel::send_control(outbound, &message, self.config.send_timeout)
                            .await;
                        continue;
                    }
                    if header.offset != incoming.expected {
                        incoming.strikes += 1;
                        if incoming.strikes > MAX_STRIKES {
                            self.checkpoint_for_failure(incoming).await?;
                            sink.emit(TransferEvent::Failed {
                                transfer_id,
                                code: ErrorCode::FileChunkOutOfOrder,
                                message: format!(
                                    "chunk at {} but expected {}",
                                    header.offset, incoming.expected
                                ),
                                retryable: true,
                            })
                            .await;
                            return Ok(SessionFlow::Continue);
                        }
                        let remaining = incoming.offer.size.saturating_sub(incoming.expected);
                        let len = remaining
                            .min(self.config.chunk_size as u64)
                            .min(MAX_CHUNK_LEN as u64);
                        let request = FileMessage::Retransmit {
                            transfer_id,
                            offset: incoming.expected,
                            len: len as u32,
                        };
                        tracing::warn!(
                            got = header.offset,
                            expected = incoming.expected,
                            "out-of-order chunk, requesting retransmit"
                        );
                        if channel::send_control(outbound, &request, self.config.send_timeout)
                            .await
                            .is_err()
                        {
                            return self
                                .disconnected(incoming, sink, "peer channel closed")
                                .await;
                        }
                        continue;
                    }
                    if incoming.expected.saturating_add(body.len() as u64) > incoming.offer.size {
                        self.checkpoint_for_failure(incoming).await?;
                        sink.emit(TransferEvent::Failed {
                            transfer_id,
                            code: ErrorCode::FileTooLarge,
                            message: "peer sent more bytes than the offer declared".into(),
                            retryable: false,
                        })
                        .await;
                        return Ok(SessionFlow::Continue);
                    }
                    incoming
                        .file
                        .write_all(&body)
                        .await
                        .map_err(|e| io_error("write partial file", e))?;
                    incoming.hasher.update(&body);
                    incoming.expected += body.len() as u64;

                    if incoming.expected.saturating_sub(incoming.last_journal)
                        >= self.config.journal_interval
                    {
                        self.persist_progress(incoming).await?;
                    }
                    if incoming.expected.saturating_sub(incoming.last_progress)
                        >= self.config.progress_interval
                    {
                        incoming.last_progress = incoming.expected;
                        sink.emit(TransferEvent::Progress {
                            transfer_id,
                            transferred: incoming.expected,
                            total: incoming.offer.size,
                        })
                        .await;
                        let message = FileMessage::Progress {
                            transfer_id,
                            received: incoming.expected,
                        };
                        let _ = channel::send_control(outbound, &message, self.config.send_timeout)
                            .await;
                    }
                    if header.last || incoming.expected >= incoming.offer.size {
                        break;
                    }
                }
            }
        }

        self.finalize(incoming, outbound, sink).await
    }

    /// Durable state at a failure boundary: keep the partial file for resume, or
    /// drop it when the operator disabled partial retention.
    async fn checkpoint_for_failure(&self, incoming: &mut Incoming) -> Result<()> {
        if self.config.keep_partial_on_error {
            self.persist_progress(incoming).await
        } else {
            self.discard_partial(incoming).await;
            Ok(())
        }
    }

    /// The transport vanished: flush, journal, report, and keep the partial
    /// file so a later offer can resume from it.
    async fn disconnected(
        &self,
        incoming: &mut Incoming,
        sink: &EventSink,
        reason: &str,
    ) -> Result<SessionFlow> {
        self.checkpoint_for_failure(incoming).await?;
        sink.emit(TransferEvent::Failed {
            transfer_id: incoming.offer.transfer_id,
            code: ErrorCode::FileTransferAborted,
            message: reason.to_string(),
            retryable: false,
        })
        .await;
        Ok(SessionFlow::Stop)
    }

    /// Flush the partial file and atomically persist offset + prefix digest.
    async fn persist_progress(&self, incoming: &mut Incoming) -> Result<()> {
        if incoming.expected == 0 {
            return Ok(());
        }
        incoming
            .file
            .flush()
            .await
            .map_err(|e| io_error("flush partial file", e))?;
        incoming
            .file
            .sync_data()
            .await
            .map_err(|e| io_error("sync partial file", e))?;
        let digest = hash::live_digest(&incoming.hasher);
        incoming.journal.record(incoming.expected, digest);
        self.shared.journals.save(&incoming.journal).await?;
        incoming.last_journal = incoming.expected;
        Ok(())
    }

    async fn finalize(
        &self,
        incoming: &mut Incoming,
        outbound: &mpsc::Sender<Frame>,
        sink: &EventSink,
    ) -> Result<SessionFlow> {
        let transfer_id = incoming.offer.transfer_id;
        incoming
            .file
            .flush()
            .await
            .map_err(|e| io_error("flush partial file", e))?;
        incoming
            .file
            .sync_all()
            .await
            .map_err(|e| io_error("sync partial file", e))?;

        // Authoritative check: re-read what is actually on disk, not what we
        // believe we wrote. A corrupted write must never be published.
        let (len, digest) = hash::hash_file(&incoming.part).await?;
        if len != incoming.offer.size || digest != incoming.offer.sha256 {
            let evidence = self.quarantine(incoming).await?;
            let _ = self.shared.journals.remove(transfer_id).await;
            let err = error::hash_mismatch(&incoming.offer.sha256, &digest)
                .with_detail(format!("quarantined at {}", evidence.display()));
            let message = FileMessage::Error {
                transfer_id,
                code: err.code.number(),
                message: err.message.clone(),
            };
            let _ = channel::send_control(outbound, &message, self.config.send_timeout).await;
            sink.emit(TransferEvent::Failed {
                transfer_id,
                code: err.code,
                message: format!("{}; evidence kept at {}", err.message, evidence.display()),
                retryable: false,
            })
            .await;
            tracing::error!(?evidence, "digest mismatch, partial file quarantined");
            return Ok(SessionFlow::Continue);
        }

        let published = self.publish(incoming).await?;
        let _ = self.shared.journals.remove(transfer_id).await;
        let _ = tokio::fs::remove_file(&incoming.part).await;

        let message = FileMessage::Verified {
            transfer_id,
            path: published.to_string_lossy().into_owned(),
            bytes: incoming.offer.size,
        };
        let _ = channel::send_control(outbound, &message, self.config.send_timeout).await;
        sink.emit(TransferEvent::Progress {
            transfer_id,
            transferred: incoming.offer.size,
            total: incoming.offer.size,
        })
        .await;
        sink.emit(TransferEvent::Completed {
            transfer_id,
            path: Some(published),
            bytes: incoming.offer.size,
            sha256: incoming.offer.sha256.clone(),
            resumed_from: incoming.journal.offset.min(incoming.expected),
            skipped: false,
        })
        .await;
        Ok(SessionFlow::Continue)
    }

    /// Move a failed file aside so the evidence survives.
    async fn quarantine(&self, incoming: &mut Incoming) -> Result<PathBuf> {
        tokio::fs::create_dir_all(&self.shared.quarantine_dir)
            .await
            .map_err(|e| io_error("create quarantine directory", e))?;
        let name = incoming
            .dest
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file");
        let target = self.shared.quarantine_dir.join(format!(
            "{}-{}-{}",
            incoming.offer.transfer_id.as_id128().encode(),
            crate::time::now_ms(),
            name
        ));
        match tokio::fs::rename(&incoming.part, &target).await {
            Ok(()) => Ok(target),
            Err(err) => Err(io_error("quarantine partial file", err)),
        }
    }

    /// Atomically move the verified partial file into place.
    async fn publish(&self, incoming: &mut Incoming) -> Result<PathBuf> {
        let mut dest = incoming.dest.clone();
        let overwrite = incoming.policy == ConflictPolicy::Overwrite && self.config.allow_overwrite;
        if overwrite {
            path::reject_symlink(&dest).await?;
        } else {
            let mut index = 1u32;
            while tokio::fs::symlink_metadata(&dest).await.is_ok() {
                dest = path::numbered_path(&incoming.dest, index);
                index += 1;
                if index > MAX_RENAME_ATTEMPTS {
                    return Err(EasyRemoteError::new(
                        ErrorCode::FileAlreadyExists,
                        "no free destination name",
                    ));
                }
            }
        }
        tokio::fs::rename(&incoming.part, &dest)
            .await
            .map_err(|e| io_error("publish received file", e))?;
        incoming.dest = dest.clone();
        Ok(dest)
    }

    /// Remove the partial file and journal after an explicit cancel.
    async fn discard_partial(&self, incoming: &mut Incoming) {
        match tokio::fs::remove_file(&incoming.part).await {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => tracing::warn!("could not remove partial file: {err}"),
        }
        if let Err(err) = self
            .shared
            .journals
            .remove(incoming.offer.transfer_id)
            .await
        {
            tracing::warn!("could not remove journal: {}", err.message);
        }
    }

    async fn plan_conflict(&self, offer: &FileOffer, dest: &Path) -> Result<Plan> {
        let exists = tokio::fs::symlink_metadata(dest).await.is_ok();
        if !exists {
            return Ok(Plan::Write(
                self.reserve(dest, false).await?,
                offer.conflict_policy,
            ));
        }
        let mut policy = offer.conflict_policy;
        if policy == ConflictPolicy::Ask {
            policy = self.ask_conflict(offer, dest).await;
        }
        match policy {
            ConflictPolicy::Skip => Ok(Plan::Skip(dest.to_path_buf())),
            ConflictPolicy::Overwrite => {
                if self.config.allow_overwrite {
                    path::reject_symlink(dest).await?;
                    Ok(Plan::Write(self.reserve(dest, true).await?, policy))
                } else {
                    tracing::info!("overwrite downgraded to rename: overwrite is disabled");
                    Ok(Plan::Write(
                        self.reserve(dest, false).await?,
                        ConflictPolicy::Rename,
                    ))
                }
            }
            ConflictPolicy::Rename | ConflictPolicy::Ask => Ok(Plan::Write(
                self.reserve(dest, false).await?,
                ConflictPolicy::Rename,
            )),
        }
    }

    async fn ask_conflict(&self, offer: &FileOffer, dest: &Path) -> ConflictPolicy {
        let Some(resolver) = self.config.ask_resolver.clone() else {
            return self.config.ask_fallback;
        };
        let (reply, answer) = oneshot::channel();
        let query = ConflictQuery {
            offer: offer.clone(),
            existing: dest.to_path_buf(),
            reply,
        };
        if resolver.send(query).await.is_err() {
            return self.config.ask_fallback;
        }
        match tokio::time::timeout(self.config.ask_timeout, answer).await {
            Ok(Ok(policy)) if policy != ConflictPolicy::Ask => policy,
            _ => self.config.ask_fallback,
        }
    }

    /// Reserve a destination name for the duration of the transfer.
    async fn reserve(&self, dest: &Path, overwrite: bool) -> Result<Reservation> {
        let mut index = 0u32;
        loop {
            let candidate = if index == 0 {
                dest.to_path_buf()
            } else {
                path::numbered_path(dest, index)
            };
            let exists = tokio::fs::symlink_metadata(&candidate).await.is_ok();
            let usable = if index == 0 {
                overwrite || !exists
            } else {
                !exists
            };
            if usable {
                let mut set = self
                    .shared
                    .reserved
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                if set.insert(candidate.clone()) {
                    drop(set);
                    return Ok(Reservation {
                        shared: Arc::clone(&self.shared),
                        path: candidate,
                    });
                }
            }
            index += 1;
            if index > MAX_RENAME_ATTEMPTS {
                return Err(EasyRemoteError::new(
                    ErrorCode::FileAlreadyExists,
                    "no free destination name",
                ));
            }
        }
    }
}

enum Plan {
    Write(Reservation, ConflictPolicy),
    Skip(PathBuf),
}

async fn open_part_file(part: &Path, start: u64) -> Result<tokio::fs::File> {
    if let Some(parent) = part.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| io_error("create temp directory", e))?;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(start == 0)
        .open(part)
        .await
        .map_err(|e| io_error("open partial file", e))?;
    if start > 0 {
        file.set_len(start)
            .await
            .map_err(|e| io_error("truncate partial file", e))?;
        file.seek(SeekFrom::Start(start))
            .await
            .map_err(|e| io_error("seek partial file", e))?;
    }
    Ok(file)
}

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
