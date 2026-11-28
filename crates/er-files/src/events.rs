//! Transfer events and outcomes.

use crate::time::now_ms;
use er_core::error::ErrorCode;
use er_core::ids::TransferId;
use std::path::PathBuf;
use tokio::sync::mpsc;

/// Progress / terminal notifications emitted by both drivers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferEvent {
    /// Absolute number of bytes durably accepted (or sent) so far.
    Progress {
        transfer_id: TransferId,
        transferred: u64,
        total: u64,
    },
    Completed {
        transfer_id: TransferId,
        path: Option<PathBuf>,
        bytes: u64,
        sha256: String,
        resumed_from: u64,
        skipped: bool,
    },
    Failed {
        transfer_id: TransferId,
        code: ErrorCode,
        message: String,
        retryable: bool,
    },
    Cancelled {
        transfer_id: TransferId,
        transferred: u64,
    },
}

impl TransferEvent {
    pub fn transfer_id(&self) -> TransferId {
        match self {
            TransferEvent::Progress { transfer_id, .. }
            | TransferEvent::Completed { transfer_id, .. }
            | TransferEvent::Failed { transfer_id, .. }
            | TransferEvent::Cancelled { transfer_id, .. } => *transfer_id,
        }
    }
}

/// Result of a completed send or receive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferOutcome {
    pub transfer_id: TransferId,
    pub bytes: u64,
    /// Offset the peer asked us to start from (0 for a fresh transfer).
    pub resumed_from: u64,
    pub sha256: String,
    /// Final path reported by the receiver (sender side) or published path
    /// (receiver side).
    pub destination: Option<PathBuf>,
    /// True when the receiver kept an existing file untouched.
    pub skipped: bool,
}

/// Whether a session driver should keep reading frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionFlow {
    Continue,
    Stop,
}

/// Small wrapper that never lets a slow consumer stall a transfer: progress
/// events are dropped when the queue is full, terminal events are delivered.
#[derive(Debug, Clone)]
pub(crate) struct EventSink {
    tx: Option<mpsc::Sender<TransferEvent>>,
}

impl EventSink {
    pub(crate) fn new(tx: mpsc::Sender<TransferEvent>) -> Self {
        Self { tx: Some(tx) }
    }

    pub(crate) async fn emit(&self, event: TransferEvent) {
        let Some(tx) = &self.tx else { return };
        match &event {
            TransferEvent::Progress { .. } => {
                if let Err(err) = tx.try_send(event) {
                    tracing::trace!(at_ms = now_ms(), "progress event dropped: {err}");
                }
            }
            _ => {
                if tx.send(event).await.is_err() {
                    tracing::debug!("event consumer gone, terminal event dropped");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn progress_is_dropped_when_full_but_terminal_is_delivered() {
        let (tx, mut rx) = mpsc::channel(1);
        let sink = EventSink::new(tx);
        let id = TransferId::generate();
        sink.emit(TransferEvent::Progress {
            transfer_id: id,
            transferred: 1,
            total: 2,
        })
        .await;
        // Second progress event must not block.
        sink.emit(TransferEvent::Progress {
            transfer_id: id,
            transferred: 2,
            total: 2,
        })
        .await;
        let delivered = rx.recv().await.expect("first progress");
        assert_eq!(delivered.transfer_id(), id);

        let done = TransferEvent::Completed {
            transfer_id: id,
            path: None,
            bytes: 2,
            sha256: "a".repeat(64),
            resumed_from: 0,
            skipped: false,
        };
        let waiter = tokio::spawn({
            let sink = sink.clone();
            let done = done.clone();
            async move { sink.emit(done).await }
        });
        waiter.await.expect("emit");
        assert_eq!(rx.recv().await.expect("completed"), done);
    }

    #[test]
    fn event_transfer_id_matches() {
        let id = TransferId::generate();
        let event = TransferEvent::Cancelled {
            transfer_id: id,
            transferred: 5,
        };
        assert_eq!(event.transfer_id(), id);
    }
}
