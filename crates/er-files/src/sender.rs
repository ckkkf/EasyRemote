//! Sending side of a file transfer.
//!
//! Lifecycle: open (real file, streaming digest) -> offer -> accept ->
//! chunk stream -> complete -> verified. Every state transition has a bounded
//! wait and the chunk stream honours cancellation, optional rate limiting and
//! peer retransmission requests.

use crate::cancel::CancelToken;
use crate::channel;
use crate::chunk::{self, FileFrame};
use crate::error;
use crate::events::{EventSink, TransferEvent, TransferOutcome};
use crate::hash;
use crate::limiter::RateLimiter;
use crate::path::sanitize_file_name;
use crate::time::mtime_ms;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::TransferId;
use er_proto::file::{ConflictPolicy, FileAccept, FileMessage, FileOffer, MAX_CHUNK_LEN};
use er_proto::Frame;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};
use tokio::sync::mpsc;

/// Smallest chunk we are willing to send (protocol overhead would dominate).
pub const MIN_CHUNK_LEN: u32 = 4 * 1024;
/// Default negotiated chunk (well under the 1 MiB protocol ceiling).
pub const DEFAULT_CHUNK_LEN: u32 = 256 * 1024;
/// Default progress cadence.
pub const DEFAULT_PROGRESS_INTERVAL: u64 = 1024 * 1024;

#[derive(Debug, Clone)]
pub struct SenderConfig {
    pub chunk_size: u32,
    /// How often the offer / completion is re-sent when the peer stays silent.
    pub max_retries: u32,
    /// Wait for the peer to accept the offer or verify the digest.
    pub ack_timeout: Duration,
    /// Per-frame send timeout (channel back-pressure).
    pub send_timeout: Duration,
    /// Optional egress limit in bytes per second.
    pub rate_limit_bps: Option<u64>,
    pub progress_interval: u64,
    pub conflict_policy: ConflictPolicy,
    /// Optional relative directory hint for the receiver.
    pub relative_dir: Option<String>,
}

impl Default for SenderConfig {
    fn default() -> Self {
        Self {
            chunk_size: DEFAULT_CHUNK_LEN,
            max_retries: 3,
            ack_timeout: Duration::from_secs(30),
            send_timeout: Duration::from_secs(30),
            rate_limit_bps: None,
            progress_interval: DEFAULT_PROGRESS_INTERVAL,
            conflict_policy: ConflictPolicy::Rename,
            relative_dir: None,
        }
    }
}

impl SenderConfig {
    fn validate(&self) -> Result<()> {
        if self.max_retries > 10 {
            return Err(error::invalid_offer(
                "max_retries above 10 is not supported",
            ));
        }
        if self.ack_timeout.is_zero() || self.send_timeout.is_zero() {
            return Err(error::invalid_offer("timeouts must be non-zero"));
        }
        if self.progress_interval == 0 {
            return Err(error::invalid_offer("progress interval must be non-zero"));
        }
        Ok(())
    }

    /// Chunk size clamped into the protocol-accepted window.
    pub fn effective_chunk_size(&self) -> u32 {
        self.chunk_size.clamp(MIN_CHUNK_LEN, MAX_CHUNK_LEN as u32)
    }
}

/// Outcome of the offer/accept exchange.
enum Handshake {
    Accepted {
        start_offset: u64,
        chunk_size: u32,
    },
    /// The receiver already had a file it was told to skip; nothing to send.
    Skipped {
        path: Option<PathBuf>,
    },
}

/// A file opened for sending, with its digest already computed.
#[derive(Debug)]
pub struct FileSender {
    path: PathBuf,
    name: String,
    size: u64,
    mtime: i64,
    sha256: String,
    transfer_id: TransferId,
    config: SenderConfig,
    cancel: CancelToken,
    progress: Arc<AtomicU64>,
}

impl FileSender {
    pub async fn open(path: impl Into<PathBuf>, config: SenderConfig) -> Result<Self> {
        Self::open_with_id(path, config, TransferId::generate()).await
    }

    /// Deterministic transfer id, used by tests and by resumable callers that
    /// keep their own id across restarts.
    pub async fn open_with_id(
        path: impl Into<PathBuf>,
        config: SenderConfig,
        transfer_id: TransferId,
    ) -> Result<Self> {
        config.validate()?;
        let path = path.into();
        let meta = tokio::fs::metadata(&path)
            .await
            .map_err(|e| error::io_error("stat source", e))?;
        if !meta.is_file() {
            return Err(EasyRemoteError::new(
                ErrorCode::FileNotFound,
                format!("{} is not a regular file", path.display()),
            ));
        }
        let size = meta.len();
        let mtime = mtime_ms(&meta);
        let raw_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| error::path_invalid("source file has no usable name"))?;
        let name = sanitize_file_name(raw_name)?;

        let (hashed_len, sha256) = hash::hash_file(&path).await?;
        if hashed_len != size {
            return Err(error::aborted(
                "source file changed while computing its digest",
            ));
        }
        Ok(Self {
            path,
            name,
            size,
            mtime,
            sha256,
            transfer_id,
            config,
            cancel: CancelToken::new(),
            progress: Arc::new(AtomicU64::new(0)),
        })
    }

    pub fn transfer_id(&self) -> TransferId {
        self.transfer_id
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// Cancellation handle; the token is checked between chunks and raced
    /// against every protocol wait.
    pub fn cancel_token(&self) -> CancelToken {
        self.cancel.clone()
    }

    /// Live byte counter, safe to share with a UI thread.
    pub fn progress_handle(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.progress)
    }

    /// Wire offer for this file.
    pub fn offer(&self) -> FileOffer {
        FileOffer {
            transfer_id: self.transfer_id,
            name: self.name.clone(),
            relative_dir: self.config.relative_dir.clone(),
            size: self.size,
            mtime_ms: self.mtime,
            sha256: self.sha256.clone(),
            chunk_size: self.config.effective_chunk_size(),
            resume_from: 0,
            conflict_policy: self.config.conflict_policy,
        }
    }

    /// Drive one complete transfer over the given duplex channels.
    pub async fn run(
        self,
        mut inbound: mpsc::Receiver<Frame>,
        outbound: mpsc::Sender<Frame>,
        events: mpsc::Sender<TransferEvent>,
    ) -> Result<TransferOutcome> {
        let sink = EventSink::new(events);
        let transfer_id = self.transfer_id;
        match self.run_session(&mut inbound, &outbound, &sink).await {
            Ok(outcome) => {
                sink.emit(TransferEvent::Completed {
                    transfer_id,
                    path: outcome.destination.clone(),
                    bytes: outcome.bytes,
                    sha256: outcome.sha256.clone(),
                    resumed_from: outcome.resumed_from,
                    skipped: outcome.skipped,
                })
                .await;
                Ok(outcome)
            }
            Err(err) => {
                if err.code == ErrorCode::Cancelled {
                    let cancel = FileMessage::Cancel {
                        transfer_id,
                        reason: err.message.clone(),
                    };
                    let _ =
                        channel::send_control(&outbound, &cancel, self.config.send_timeout).await;
                    sink.emit(TransferEvent::Cancelled {
                        transfer_id,
                        transferred: self.progress.load(Ordering::SeqCst),
                    })
                    .await;
                } else {
                    let error_msg = FileMessage::Error {
                        transfer_id,
                        code: err.code.number(),
                        message: err.message.clone(),
                    };
                    let _ = channel::send_control(&outbound, &error_msg, self.config.send_timeout)
                        .await;
                    sink.emit(TransferEvent::Failed {
                        transfer_id,
                        code: err.code,
                        message: err.message.clone(),
                        retryable: err.retryable(),
                    })
                    .await;
                }
                Err(err)
            }
        }
    }

    /// 打开源文件、定位到续传点，并把分片大小与限速器准备好。
    ///
    /// 分片大小取「对端给的 / 配置上限 / 协议上限」三者的最小值，
    /// 且不低于 `MIN_CHUNK_LEN`——太小的分片会让每帧开销超过载荷本身。
    async fn open_source(
        &self,
        start_offset: u64,
        chunk_size: u32,
        sink: &EventSink,
    ) -> Result<(tokio::fs::File, u32, Option<RateLimiter>)> {
        let chunk = chunk_size
            .max(MIN_CHUNK_LEN)
            .min(self.config.effective_chunk_size())
            .min(MAX_CHUNK_LEN as u32);
        self.progress.store(start_offset, Ordering::SeqCst);
        sink.emit(TransferEvent::Progress {
            transfer_id: self.transfer_id,
            transferred: start_offset,
            total: self.size,
        })
        .await;

        let limiter = self.config.rate_limit_bps.map(RateLimiter::new);
        let mut file = tokio::fs::File::open(&self.path)
            .await
            .map_err(|e| error::io_error("open source", e))?;
        if start_offset > 0 {
            file.seek(SeekFrom::Start(start_offset))
                .await
                .map_err(|e| error::io_error("seek source", e))?;
        }
        Ok((file, chunk, limiter))
    }

    async fn run_session(
        &self,
        inbound: &mut mpsc::Receiver<Frame>,
        outbound: &mpsc::Sender<Frame>,
        sink: &EventSink,
    ) -> Result<TransferOutcome> {
        let (start_offset, chunk_size) = match self.handshake(inbound, outbound).await? {
            Handshake::Accepted {
                start_offset,
                chunk_size,
            } => (start_offset, chunk_size),
            Handshake::Skipped { path } => {
                return Ok(TransferOutcome {
                    transfer_id: self.transfer_id,
                    bytes: self.size,
                    resumed_from: 0,
                    sha256: self.sha256.clone(),
                    destination: path,
                    skipped: true,
                });
            }
        };
        let resumed_from = start_offset;
        let (mut file, chunk, mut limiter) =
            self.open_source(start_offset, chunk_size, sink).await?;

        let mut offset = start_offset;
        let mut last_report = start_offset;
        let mut buf = vec![0u8; chunk as usize];
        loop {
            if self.cancel.is_cancelled() {
                return Err(error::cancelled());
            }
            if let Some((retry_offset, retry_len)) = self.pump_inbound(inbound).await? {
                self.send_range(retry_offset, retry_len as u64, outbound, &mut limiter)
                    .await?;
            }

            let remaining = self.size.saturating_sub(offset);
            let want = remaining.min(chunk as u64) as usize;
            if want > 0 {
                file.read_exact(&mut buf[..want]).await.map_err(|e| {
                    error::aborted(format!("source read failed at offset {offset}: {e}"))
                })?;
            }
            let last = offset + want as u64 >= self.size;
            let frame = chunk::encode_chunk(self.transfer_id, offset, last, &buf[..want])?;
            channel::send_frame_retry(
                outbound,
                frame,
                self.config.send_timeout,
                self.config.max_retries,
            )
            .await?;
            offset += want as u64;
            self.progress.store(offset, Ordering::SeqCst);
            if let Some(limiter) = limiter.as_mut() {
                if want > 0 {
                    limiter.consume(want as u64).await;
                }
            }
            if last || offset.saturating_sub(last_report) >= self.config.progress_interval {
                last_report = offset;
                sink.emit(TransferEvent::Progress {
                    transfer_id: self.transfer_id,
                    transferred: offset,
                    total: self.size,
                })
                .await;
            }
            if last {
                break;
            }
        }

        self.ensure_source_unchanged().await?;
        let (verified_path, skipped) = self.finish(inbound, outbound).await?;
        Ok(TransferOutcome {
            transfer_id: self.transfer_id,
            bytes: self.size,
            resumed_from,
            sha256: self.sha256.clone(),
            destination: verified_path,
            skipped,
        })
    }

    /// Offer/accept exchange with bounded retransmission of the offer.
    async fn handshake(
        &self,
        inbound: &mut mpsc::Receiver<Frame>,
        outbound: &mpsc::Sender<Frame>,
    ) -> Result<Handshake> {
        let offer = FileMessage::Offer(self.offer());
        let mut attempt = 0u32;
        loop {
            channel::send_control(outbound, &offer, self.config.send_timeout).await?;
            let waited = tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return Err(error::cancelled()),
                result = tokio::time::timeout(
                    self.config.ack_timeout,
                    channel::next_control(inbound),
                ) => result,
            };
            match waited {
                Err(_elapsed) => {
                    attempt += 1;
                    if attempt > self.config.max_retries {
                        return Err(error::timeout_error(
                            "receiver did not accept the offer before the retry budget ran out",
                        ));
                    }
                    tracing::warn!(attempt, "offer not accepted yet, retrying");
                }
                Ok(Ok(None)) => {
                    return Err(error::aborted("peer channel closed during handshake"));
                }
                Ok(Ok(Some(message))) => match message {
                    FileMessage::Accept(FileAccept {
                        start_offset,
                        chunk_size,
                        ..
                    }) => {
                        if start_offset > self.size {
                            return Err(error::chunk_out_of_order(format!(
                                "receiver asked to start at {start_offset}, file is {} bytes",
                                self.size
                            )));
                        }
                        if chunk_size == 0 {
                            return Err(error::invalid_offer(
                                "receiver accepted with chunk size 0",
                            ));
                        }
                        return Ok(Handshake::Accepted {
                            start_offset,
                            chunk_size,
                        });
                    }
                    FileMessage::Verified { path, .. } => {
                        // Conflict policy "skip": the receiver kept its file and
                        // completed without a single data byte on the wire.
                        let destination = if path.is_empty() {
                            None
                        } else {
                            Some(PathBuf::from(path))
                        };
                        return Ok(Handshake::Skipped { path: destination });
                    }
                    FileMessage::Reject { code, message, .. } => {
                        return Err(EasyRemoteError::new(
                            error::code_from_peer(code),
                            format!("offer rejected: {message}"),
                        ));
                    }
                    FileMessage::Cancel { reason, .. } => {
                        return Err(error::cancelled_with(reason));
                    }
                    FileMessage::Error { code, message, .. } => {
                        return Err(EasyRemoteError::new(
                            error::code_from_peer(code),
                            format!("receiver error: {message}"),
                        ));
                    }
                    other => {
                        tracing::debug!(?other, "ignoring message during handshake");
                    }
                },
                Ok(Err(err)) => return Err(err),
            }
        }
    }

    /// Non-blocking look at the inbound channel while streaming.
    async fn pump_inbound(
        &self,
        inbound: &mut mpsc::Receiver<Frame>,
    ) -> Result<Option<(u64, u32)>> {
        loop {
            match inbound.try_recv() {
                Ok(frame) => match chunk::decode_file_frame(&frame)? {
                    FileFrame::Control(FileMessage::Cancel { reason, .. }) => {
                        tracing::info!("receiver cancelled the transfer: {reason}");
                        self.cancel.cancel();
                        return Ok(None);
                    }
                    FileFrame::Control(FileMessage::Retransmit { offset, len, .. }) => {
                        if offset >= self.size {
                            return Err(error::chunk_out_of_order(format!(
                                "retransmit request at {offset} is past the end of the file"
                            )));
                        }
                        return Ok(Some((offset, len)));
                    }
                    FileFrame::Control(FileMessage::Error { code, message, .. }) => {
                        return Err(EasyRemoteError::new(
                            error::code_from_peer(code),
                            format!("receiver error: {message}"),
                        ));
                    }
                    _ => {}
                },
                Err(mpsc::error::TryRecvError::Empty) => return Ok(None),
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    return Err(error::aborted("peer channel closed mid-transfer"));
                }
            }
        }
    }

    async fn send_range(
        &self,
        offset: u64,
        len: u64,
        outbound: &mpsc::Sender<Frame>,
        limiter: &mut Option<RateLimiter>,
    ) -> Result<()> {
        let mut file = tokio::fs::File::open(&self.path)
            .await
            .map_err(|e| error::io_error("reopen source", e))?;
        file.seek(SeekFrom::Start(offset))
            .await
            .map_err(|e| error::io_error("seek source", e))?;
        let chunk = self.config.effective_chunk_size() as u64;
        let mut cursor = offset;
        let mut remaining = len.min(self.size.saturating_sub(offset));
        let mut buf = vec![0u8; chunk as usize];
        while remaining > 0 {
            if self.cancel.is_cancelled() {
                return Err(error::cancelled());
            }
            let want = remaining.min(chunk) as usize;
            file.read_exact(&mut buf[..want])
                .await
                .map_err(|e| error::aborted(format!("retransmit read failed at {cursor}: {e}")))?;
            let frame = chunk::encode_chunk(self.transfer_id, cursor, false, &buf[..want])?;
            channel::send_frame_retry(
                outbound,
                frame,
                self.config.send_timeout,
                self.config.max_retries,
            )
            .await?;
            cursor += want as u64;
            remaining -= want as u64;
            if let Some(limiter) = limiter.as_mut() {
                limiter.consume(want as u64).await;
            }
        }
        Ok(())
    }

    /// A sender must not advertise a digest that no longer matches the file.
    async fn ensure_source_unchanged(&self) -> Result<()> {
        let meta = tokio::fs::metadata(&self.path)
            .await
            .map_err(|e| error::io_error("re-stat source", e))?;
        if meta.len() != self.size || mtime_ms(&meta) != self.mtime {
            return Err(error::aborted(
                "source file changed while the transfer was in flight",
            ));
        }
        Ok(())
    }

    /// Send the completion note and wait for the receiver's verification.
    async fn finish(
        &self,
        inbound: &mut mpsc::Receiver<Frame>,
        outbound: &mpsc::Sender<Frame>,
    ) -> Result<(Option<PathBuf>, bool)> {
        let complete = FileMessage::Complete {
            transfer_id: self.transfer_id,
            sha256: self.sha256.clone(),
        };
        let mut attempt = 0u32;
        loop {
            channel::send_control(outbound, &complete, self.config.send_timeout).await?;
            let waited = tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return Err(error::cancelled()),
                result = tokio::time::timeout(
                    self.config.ack_timeout,
                    self.wait_verified(inbound, outbound),
                ) => result,
            };
            match waited {
                Ok(Ok(outcome)) => return Ok(outcome),
                Ok(Err(err)) => return Err(err),
                Err(_elapsed) => {
                    attempt += 1;
                    if attempt > self.config.max_retries {
                        return Err(error::timeout_error(
                            "receiver did not confirm the digest before the retry budget ran out",
                        ));
                    }
                    tracing::warn!(attempt, "completion not verified yet, retrying");
                }
            }
        }
    }

    async fn wait_verified(
        &self,
        inbound: &mut mpsc::Receiver<Frame>,
        outbound: &mpsc::Sender<Frame>,
    ) -> Result<(Option<PathBuf>, bool)> {
        loop {
            match channel::next_control(inbound).await? {
                None => return Err(error::aborted("peer channel closed before verification")),
                Some(FileMessage::Verified { path, bytes, .. }) => {
                    let destination = if path.is_empty() {
                        None
                    } else {
                        Some(PathBuf::from(path))
                    };
                    let skipped = bytes == 0 && self.size > 0;
                    return Ok((destination, skipped));
                }
                Some(FileMessage::Error { code, message, .. }) => {
                    return Err(EasyRemoteError::new(
                        error::code_from_peer(code),
                        format!("receiver failed the transfer: {message}"),
                    ));
                }
                Some(FileMessage::Cancel { reason, .. }) => {
                    return Err(error::cancelled_with(reason));
                }
                Some(FileMessage::Retransmit { offset, len, .. }) => {
                    tracing::info!(
                        offset,
                        len,
                        "receiver asked for a retransmit after completion"
                    );
                    // Late repairs bypass the egress limiter: the peer is
                    // already waiting and the volume is bounded by len.
                    let mut unlimited: Option<RateLimiter> = None;
                    self.send_range(offset, len as u64, outbound, &mut unlimited)
                        .await?;
                }
                Some(_) => continue,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_size_is_clamped() {
        let mut config = SenderConfig {
            chunk_size: 1,
            ..SenderConfig::default()
        };
        assert_eq!(config.effective_chunk_size(), MIN_CHUNK_LEN);
        config.chunk_size = u32::MAX;
        assert_eq!(config.effective_chunk_size(), MAX_CHUNK_LEN as u32);
    }

    #[test]
    fn invalid_timeouts_are_rejected() {
        let mut config = SenderConfig {
            ack_timeout: Duration::ZERO,
            ..SenderConfig::default()
        };
        assert!(config.validate().is_err());
        config.ack_timeout = Duration::from_secs(1);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn progress_interval_must_be_positive() {
        let config = SenderConfig {
            progress_interval: 0,
            ..SenderConfig::default()
        };
        assert!(config.validate().is_err());
    }

    #[tokio::test]
    async fn open_hashes_a_real_file() {
        use std::sync::atomic::Ordering;
        let dir = std::env::temp_dir().join(format!(
            "er-files-sender-unit-{}-{}",
            std::process::id(),
            crate::time::now_ms()
        ));
        tokio::fs::create_dir_all(&dir).await.expect("dir");
        let path = dir.join("sample.txt");
        tokio::fs::write(&path, b"hello file sender")
            .await
            .expect("write");

        let sender = FileSender::open(&path, SenderConfig::default())
            .await
            .expect("open");
        assert_eq!(sender.size(), 17);
        let offer = sender.offer();
        assert_eq!(offer.name, "sample.txt");
        assert_eq!(offer.size, 17);
        assert_eq!(offer.sha256.len(), 64);
        assert_eq!(offer.chunk_size, DEFAULT_CHUNK_LEN);
        assert_eq!(sender.progress_handle().load(Ordering::SeqCst), 0);

        tokio::fs::remove_dir_all(&dir).await.expect("cleanup");
    }

    #[tokio::test]
    async fn open_rejects_missing_and_directory_paths() {
        let dir = std::env::temp_dir().join(format!(
            "er-files-sender-missing-{}-{}",
            std::process::id(),
            crate::time::now_ms()
        ));
        tokio::fs::create_dir_all(&dir).await.expect("dir");

        let missing = dir.join("nope.bin");
        let err = FileSender::open(&missing, SenderConfig::default())
            .await
            .expect_err("missing");
        assert_eq!(err.code, ErrorCode::FileNotFound);

        let err = FileSender::open(&dir, SenderConfig::default())
            .await
            .expect_err("directory");
        assert_eq!(err.code, ErrorCode::FileNotFound);

        tokio::fs::remove_dir_all(&dir).await.expect("cleanup");
    }
}
