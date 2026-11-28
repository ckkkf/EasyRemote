//! Session orchestration for EasyRemote: host agent and controller client.
//!
//! The crate is the only place that knows how the control plane, the peer
//! session, the media pipeline and the data services fit together. Everything
//! below it is a library with its own tests.

pub mod control;
pub mod selftest;
pub mod session;
pub mod ws_media;
