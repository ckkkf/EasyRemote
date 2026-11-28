//! Frame channel helpers shared by both drivers.

use crate::chunk::{self, FileFrame};
use crate::error;
use er_core::error::{EasyRemoteError, Result};
use er_proto::file::FileMessage;
use er_proto::Frame;
use std::time::Duration;
use tokio::sync::mpsc;

/// Bounded send with a timeout so a peer that stops reading cannot wedge the
/// transfer forever.
pub(crate) async fn send_frame(
    outbound: &mpsc::Sender<Frame>,
    frame: Frame,
    timeout: Duration,
) -> Result<()> {
    match tokio::time::timeout(timeout, outbound.send(frame)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err(error::aborted("peer channel closed")),
        Err(_) => Err(error::timeout_error("peer channel is not draining")),
    }
}

/// Send with bounded retries. Only retryable failures (timeouts) are retried;
/// a closed channel aborts immediately.
pub(crate) async fn send_frame_retry(
    outbound: &mpsc::Sender<Frame>,
    frame: Frame,
    timeout: Duration,
    retries: u32,
) -> Result<()> {
    let mut last: Option<EasyRemoteError> = None;
    for _ in 0..=retries {
        match send_frame(outbound, frame.clone(), timeout).await {
            Ok(()) => return Ok(()),
            Err(err) => {
                if !err.retryable() {
                    return Err(err);
                }
                tracing::warn!("frame send timed out, retrying: {}", err.message);
                last = Some(err);
            }
        }
    }
    match last {
        Some(err) => Err(err),
        None => Err(error::timeout_error("frame send failed")),
    }
}

pub(crate) async fn send_control(
    outbound: &mpsc::Sender<Frame>,
    message: &FileMessage,
    timeout: Duration,
) -> Result<()> {
    let frame = chunk::encode_control(message)?;
    send_frame(outbound, frame, timeout).await
}

/// Wait for the next control message. Anything that is not a control message is
/// a protocol violation at this point, so the caller gets a precise error.
pub(crate) async fn next_control(
    inbound: &mut mpsc::Receiver<Frame>,
) -> Result<Option<FileMessage>> {
    let Some(frame) = inbound.recv().await else {
        return Ok(None);
    };
    match chunk::decode_file_frame(&frame)? {
        FileFrame::Control(message) => Ok(Some(message)),
        FileFrame::Chunk { header, .. } => Err(error::chunk_out_of_order(format!(
            "unexpected chunk at offset {} while waiting for control",
            header.offset
        ))),
    }
}
