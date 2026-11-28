//! Session drivers.
//!
//! A peer connection multiplexes frames; these helpers adapt the crate to that
//! shape without owning the transport. Callers keep both directions of the
//! duplex pipe and spawn the two drivers next to the rest of their session
//! tasks.

use crate::events::{TransferEvent, TransferOutcome};
use crate::receiver::FileReceiver;
use crate::sender::FileSender;
use er_core::error::Result;
use er_proto::Frame;
use tokio::sync::mpsc;

/// Sending half of a file session.
pub async fn run_sender(
    sender: FileSender,
    inbound: mpsc::Receiver<Frame>,
    outbound: mpsc::Sender<Frame>,
    events: mpsc::Sender<TransferEvent>,
) -> Result<TransferOutcome> {
    sender.run(inbound, outbound, events).await
}

/// Receiving half of a file session; runs until the frame channel closes.
pub async fn run_receiver(
    receiver: FileReceiver,
    inbound: mpsc::Receiver<Frame>,
    outbound: mpsc::Sender<Frame>,
    events: mpsc::Sender<TransferEvent>,
) -> Result<()> {
    receiver.run(inbound, outbound, events).await
}

/// One direction of a duplex frame pipe.
pub type FrameChannel = (mpsc::Sender<Frame>, mpsc::Receiver<Frame>);

/// Build the two bounded channels a bidirectional frame pipe needs.
pub fn duplex_pipe(capacity: usize) -> (FrameChannel, FrameChannel) {
    (mpsc::channel(capacity), mpsc::channel(capacity))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn duplex_pipe_roundtrips_a_frame() {
        let ((a_tx, mut a_rx), (b_tx, mut b_rx)) = duplex_pipe(2);
        a_tx.send(Frame::new(er_proto::FrameKind::File, vec![1u8]))
            .await
            .expect("send");
        let frame = a_rx.recv().await.expect("recv");
        assert_eq!(frame.payload.as_ref(), &[1u8]);

        b_tx.send(Frame::new(er_proto::FrameKind::File, vec![2u8]))
            .await
            .expect("send");
        let frame = b_rx.recv().await.expect("recv");
        assert_eq!(frame.payload.as_ref(), &[2u8]);
        assert!(a_rx.try_recv().is_err());
    }
}
