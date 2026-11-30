//! 控制面客户端（P12-T1 从 `er-agent` 抽出）。
//!
//! 为什么抽出来：`er-agent` 是 legacy 自研会话路径，而**控制面 HTTP/WS 客户端是产品主路径**
//! （Flutter 客户端的门面 `er-client-api` 就要用它）。放在 legacy crate 里会让
//! 「产品依赖 legacy」这条边界失效，所以单独成 crate。

pub mod control;
pub mod reaper;

pub use control::{ControlClient, SignalClient};
pub use reaper::HttpPendingSource;
