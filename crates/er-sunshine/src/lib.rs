//! Sunshine host-side integration.
//!
//! Sunshine is the capture/encode/stream engine EasyRemote builds on. We do not
//! link it or modify it: it runs as a child process with a configuration file we
//! generate, and we talk to its web API for pairing and client management.
//!
//! Everything the user would otherwise configure by hand lives here:
//! * the port block (Sunshine derives 47984/47989/47990/48010 from one base
//!   port, which collides with an already installed Sunshine - so the base port
//!   is ours to choose),
//! * the web credentials,
//! * the certificate and key paths,
//! * the encoder preference.
//!
//! Protocol reference for the client side: Sunshine speaks GameStream
//! (RTSP + RTP + a control channel), so any client that implements that protocol
//! can stream from it.

pub mod config;
pub mod gate;
pub mod permissions;
pub mod process;

pub use config::{SunshineConfig, SunshineError, PORT_BLOCK};
pub use process::{SunshineHost, SunshineState};
