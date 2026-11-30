//! Session orchestration for EasyRemote: host agent and controller client.
//!
//! The crate is the only place that knows how the control plane, the peer
//! session, the media pipeline and the data services fit together. Everything
//! below it is a library with its own tests.

/// 控制面客户端已迁到 `er-control-client`（产品主路径不该藏在 legacy crate 里）。
pub use er_control_client::control;
pub mod selftest;
pub mod session;
pub mod ws_media;
