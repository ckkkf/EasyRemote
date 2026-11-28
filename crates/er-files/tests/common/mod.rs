//! Shared helpers for the er-files integration tests.
//!
//! Everything here uses real files in a real temporary directory; only the
//! transport is an in-memory duplex pipe, exactly like the peer session does.

#![allow(dead_code)]

use er_core::error::Result;
use er_core::ids::TransferId;
use er_files::{
    run_receiver, run_sender, FileReceiver, FileSender, ReceiverConfig, SenderConfig,
    TransferEvent, TransferOutcome,
};
use er_proto::file::{ChunkHeader, FileMessage};
use er_proto::{Frame, FrameKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Self-cleaning temporary directory.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(tag: &str) -> Self {
        let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("er-files-it-{tag}-{}-{unique}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Deterministic pseudo-random payload (cheap, compressible only by accident).
pub fn payload(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        out.push((state >> 33) as u8);
    }
    out
}

pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

pub async fn write_file(path: &Path, data: &[u8]) {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .expect("create parent");
    }
    tokio::fs::write(path, data).await.expect("write file");
}

pub async fn read_file(path: &Path) -> Vec<u8> {
    tokio::fs::read(path).await.expect("read file")
}

pub async fn dir_is_empty(path: &Path) -> bool {
    match tokio::fs::read_dir(path).await {
        Ok(mut entries) => entries.next_entry().await.expect("iterate").is_none(),
        Err(_) => true,
    }
}

pub fn control_frame(message: &FileMessage) -> Frame {
    let payload = serde_json::to_vec(message).expect("encode control");
    Frame::new(FrameKind::File, payload)
}

pub fn chunk_frame(id: TransferId, offset: u64, last: bool, payload: &[u8]) -> Frame {
    let header = ChunkHeader {
        transfer_id: id,
        offset,
        len: payload.len() as u32,
        last,
    };
    let bytes = header.encode(payload).expect("encode chunk");
    Frame::new(FrameKind::File, bytes)
}

pub fn decode_control(frame: &Frame) -> FileMessage {
    serde_json::from_slice(&frame.payload).expect("decode control frame")
}

/// Result bundle of a paired transfer.
pub struct TransferReport {
    pub outcome: Result<TransferOutcome>,
    pub receiver_result: Result<()>,
    pub sender_events: Vec<TransferEvent>,
    pub receiver_events: Vec<TransferEvent>,
}

pub async fn drain(mut rx: mpsc::Receiver<TransferEvent>) -> Vec<TransferEvent> {
    let mut out = Vec::new();
    while let Ok(event) = rx.try_recv() {
        out.push(event);
    }
    out
}

/// Run a sender and a receiver against each other over two bounded channels.
pub async fn run_pair(sender: FileSender, receiver: FileReceiver) -> TransferReport {
    let (s2r_tx, s2r_rx) = mpsc::channel(8);
    let (r2s_tx, r2s_rx) = mpsc::channel(64);
    let (sender_ev_tx, sender_ev_rx) = mpsc::channel(128);
    let (receiver_ev_tx, receiver_ev_rx) = mpsc::channel(128);

    let sender_task = tokio::spawn(run_sender(sender, r2s_rx, s2r_tx, sender_ev_tx));
    let receiver_task = tokio::spawn(run_receiver(receiver, s2r_rx, r2s_tx, receiver_ev_tx));

    let outcome = match tokio::time::timeout(Duration::from_secs(120), sender_task).await {
        Ok(Ok(result)) => result,
        Ok(Err(join)) => panic!("sender task failed: {join}"),
        Err(_) => panic!("sender task timed out"),
    };
    let receiver_result = match tokio::time::timeout(Duration::from_secs(30), receiver_task).await {
        Ok(Ok(result)) => result,
        Ok(Err(join)) => panic!("receiver task failed: {join}"),
        Err(_) => panic!("receiver task timed out"),
    };
    TransferReport {
        outcome,
        receiver_result,
        sender_events: drain(sender_ev_rx).await,
        receiver_events: drain(receiver_ev_rx).await,
    }
}

/// A test peer that speaks the file protocol by hand.
pub struct ManualPeer {
    pub to_receiver: mpsc::Sender<Frame>,
    pub from_receiver: mpsc::Receiver<Frame>,
    receiver_task: tokio::task::JoinHandle<Result<()>>,
    events: mpsc::Receiver<TransferEvent>,
}

impl ManualPeer {
    pub async fn new(receiver: FileReceiver) -> Self {
        let (to_receiver, inbound) = mpsc::channel(8);
        let (outbound, from_receiver) = mpsc::channel(64);
        let (events_tx, events) = mpsc::channel(64);
        let receiver_task = tokio::spawn(run_receiver(receiver, inbound, outbound, events_tx));
        Self {
            to_receiver,
            from_receiver,
            receiver_task,
            events,
        }
    }

    pub async fn send(&self, message: &FileMessage) {
        self.send_raw(control_frame(message)).await;
    }

    pub async fn send_raw(&self, frame: Frame) {
        self.to_receiver.send(frame).await.expect("peer send");
    }

    /// Next control message, with a generous but finite wait.
    pub async fn next(&mut self) -> FileMessage {
        let frame = tokio::time::timeout(Duration::from_secs(10), self.from_receiver.recv())
            .await
            .expect("timed out waiting for the receiver")
            .expect("receiver closed the channel");
        decode_control(&frame)
    }

    pub async fn expect_none(&mut self) {
        match tokio::time::timeout(Duration::from_millis(300), self.from_receiver.recv()).await {
            Ok(None) => {}
            Ok(Some(frame)) => panic!("unexpected frame: {:?}", decode_control(&frame)),
            Err(_) => {}
        }
    }

    /// Close the peer side and collect every event the receiver emitted.
    pub async fn finish(self) -> (Result<()>, Vec<TransferEvent>) {
        let Self {
            to_receiver,
            from_receiver,
            receiver_task,
            events,
        } = self;
        drop(to_receiver);
        drop(from_receiver);
        let result = match tokio::time::timeout(Duration::from_secs(10), receiver_task).await {
            Ok(Ok(result)) => result,
            Ok(Err(join)) => panic!("receiver task failed: {join}"),
            Err(_) => panic!("receiver task did not stop"),
        };
        let mut collected = Vec::new();
        let mut events = events;
        while let Ok(event) = events.try_recv() {
            collected.push(event);
        }
        (result, collected)
    }
}

/// Convenience: a full valid offer for a real file.
pub fn offer_for(
    id: TransferId,
    name: &str,
    size: u64,
    sha256: &str,
    policy: er_proto::file::ConflictPolicy,
) -> er_proto::file::FileOffer {
    er_proto::file::FileOffer {
        transfer_id: id,
        name: name.to_string(),
        relative_dir: None,
        size,
        mtime_ms: 0,
        sha256: sha256.to_string(),
        chunk_size: 64 * 1024,
        resume_from: 0,
        conflict_policy: policy,
    }
}

pub fn sender_config() -> SenderConfig {
    let mut config = SenderConfig::default();
    config.chunk_size = 64 * 1024;
    config.progress_interval = 256 * 1024;
    config.ack_timeout = Duration::from_secs(10);
    config.send_timeout = Duration::from_secs(10);
    config
}

pub fn receiver_config(root: &Path) -> ReceiverConfig {
    let mut config = ReceiverConfig::new(root);
    config.chunk_size = 64 * 1024;
    config.journal_interval = 64 * 1024;
    config.progress_interval = 256 * 1024;
    config.idle_timeout = Duration::from_secs(10);
    config
}
