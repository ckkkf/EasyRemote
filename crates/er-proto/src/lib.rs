//! Wire protocol for EasyRemote.
//!
//! Three independent channels share one set of types:
//!
//! * control plane (HTTPS + WebSocket) between client and the EasyRemote
//!   service: see modules api and control;
//! * peer control channel between controller and host, carried inside an
//!   authenticated encrypted stream: see module peer;
//! * media channel (UDP datagrams, or the WebSocket fallback used by browsers):
//!   see module media.
//!
//! Compatibility rules:
//! * the header of every message container carries a version,
//! * unknown fields are rejected on the control plane but ignored on the peer
//!   channel, so that a newer host can talk to an older controller,
//! * enums that may grow hand out an explicit Unknown path instead of failing a
//!   live session.

pub mod api;
pub mod capability;
pub mod clipboard;
pub mod control;
pub mod data_token;
pub mod file;
pub mod framing;
pub mod input;
pub mod media;
pub mod media_ws;
pub mod peer;
pub mod reaper;
pub mod signature;
pub mod update;

pub use er_core::error::{EasyRemoteError, ErrorCode};
pub use framing::{Frame, FrameKind, MAX_FRAME_LEN};
