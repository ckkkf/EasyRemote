//! 「待移出虚拟网」队列的**契约**（G37）。
//!
//! 放在 `er-proto` 而不是 `er-mesh`：实现方是控制面客户端（有 HTTP），
//! 调用方是网格控制器（有 EasyTier FFI）——两边都不该为了一个 trait 互相依赖。
//!
//! 用 RPITIT 返回 `impl Future` 而不是 `async fn`：这样 trait 仍然 `dyn`-free、
//! 不需要 `async-trait` 宏，也不需要装箱。

use std::future::Future;

/// 取清单与确认。
pub trait PendingSource {
    /// 取待移出的设备 id 列表。
    fn fetch(&mut self) -> impl Future<Output = Result<Vec<String>, String>> + Send;
    /// 确认这些设备已经移出网络（从队列里删掉）。
    fn ack(&mut self, device_ids: &[String]) -> impl Future<Output = Result<(), String>> + Send;
}

/// 真正把一台设备从虚拟网里摘掉。
pub trait PeerRemover {
    fn remove(&mut self, device_id: &str) -> impl Future<Output = Result<(), String>> + Send;
}
