//! Resumable, hash-verified file transfer service.
//!
//! This crate owns the production paths for moving a file between two
//! EasyRemote peers:
//!
//! * [`sender::FileSender`] opens a real file, computes a streaming SHA-256,
//!   chunks it, and drives the handshake / retransmission / resume protocol;
//! * [`receiver::FileReceiver`] validates the offer, sanitises paths, writes a
//!   temporary file, journals the durable offset, verifies the digest and
//!   atomically publishes the result;
//! * [`session`] wires both sides to a pair of [`tokio::sync::mpsc`] frame
//!   channels, which is the same shape the peer transport uses.
//!
//! Only the bytes on the wire are described by `er_proto::file`; everything
//! here touches the local filesystem for real (no in-memory stand-ins).
#![deny(unsafe_code)]

pub mod cancel;
pub(crate) mod channel;
pub mod chunk;
pub mod error;
pub mod events;
pub mod hash;
pub mod journal;
pub mod limiter;
pub mod path;
pub mod receiver;
pub mod sender;
pub mod session;
pub mod time;

pub use events::{SessionFlow, TransferEvent, TransferOutcome};
pub use receiver::{FileReceiver, ReceiverConfig};
pub use sender::{FileSender, SenderConfig};
pub use session::{run_receiver, run_sender};

/// Working directory (relative to the receive root) holding temporary files,
/// journals and quarantined evidence.
pub const WORK_DIR: &str = ".er-files";
