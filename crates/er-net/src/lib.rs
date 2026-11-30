//! Networking for EasyRemote: candidate gathering, STUN, path health, relay
//! client and the media datagram pipeline.
//!
//! Scope boundaries:
//! * this crate does not own the peer handshake (see er-crypto) nor the session
//!   state machine (see er-agent);
//! * it never decrypts or inspects user content beyond the media framing it is
//!   responsible for.

pub mod candidate;
pub mod media_transport;
pub mod path;
pub mod relay;
pub mod reliable;
pub mod stun;

pub use candidate::{gather, Candidate, CandidateKind};
pub use media_transport::{
    BitrateController, Dest, MediaEvent, MediaReceiver, MediaSender, ReceivedFrame,
};
pub use path::{HealthMonitor, LatencyBudget, PathKind, PathSnapshot, PathState};
pub use relay::RelayClient;
pub use reliable::{FrameReader, ReliableConfig, ReliableReceiver, ReliableSender};
pub use stun::{StunMessage, StunResult};
