//! 双端会话运行时（被控 / 主控）。
//!
//! 一个 peer session 只搬运字节；本模块把它变成远程桌面：
//!
//! * [HostRuntime]：采集 → 编码 → 视频通道、输入注入、剪贴板与文件接收（`er-hostd` 跑的就是它）；
//! * [ControllerRuntime]：解码与真实统计、输入与剪贴板出站、文件发送（`er-control` 跑的就是它）。
//!
//! 两者都与传输无关：会话由调用方通过控制面建立（直连或中继）后交进来。
//! 平台边界：采集走 er-media，注入走 er-input 的 [er_input::EventPoster]；
//! 测试用录制型 poster，绝不动真实鼠标。

mod controller;
mod host;

pub use controller::*;
pub use host::*;

use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_proto::framing::{Frame, FrameKind};
use er_proto::peer::PeerMessage;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;

/// 发送一条对等控制消息；会话已关闭时返回 ER-4002。
pub(crate) async fn send_peer(control: &mpsc::Sender<Frame>, message: &PeerMessage) -> Result<()> {
    let payload = message.encode()?;
    control
        .send(Frame::new(FrameKind::Control, payload))
        .await
        .map_err(|_| EasyRemoteError::new(ErrorCode::SessionExpired, "session closed"))
}

/// 微秒级墙钟时间戳，用于 Ping/Pong 与统计。
pub(crate) fn now_us() -> u64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(delta) => delta.as_micros() as u64,
        Err(_) => 0,
    }
}

#[cfg(test)]
mod capture_fallback_tests;
