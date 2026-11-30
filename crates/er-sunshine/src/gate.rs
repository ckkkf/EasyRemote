//! 被控端本地闸门（P6-T8）。
//!
//! 服务端的策略裁剪是**权威**；这里只是设备所有者在自己机器上的最后一道手动开关：
//!
//! * **一键暂停**：暂停期间任何入站会话都在本地被拒（服务端仍会照常记录/审计）；
//! * **本地二次确认**：即使服务端已放行（如 unattended），本机也可以要求先点一下确认。
//!
//! 这是**设备本地状态**，按 R9 的例外处理：它属于这台机器的用户意图，不该同步到
//! 服务端，也不该跨设备共享。
//!
//! **现状（2026-11-30）：这个闸门没有接进任何生产路径。**
//! `LocalGate::admit` 只有测试在调；真正的入站放行在 `er-hostd` 里走的是
//! `config.auto_approve` 布尔开关（见 G38）。也就是说「一键暂停」与「本地二次确认」
//! **现在都不会发生**。
//!
//! 为什么不现在接：确认动作需要一个原生 UI（托盘/弹窗，G24），没有它的话
//! `NeedsLocalConfirm` 只能落成「直接拒绝」——那比现在的行为更糟。
//! 接的顺序应当是：先有确认 UI，再把 `admit` 接进入站路径。

use er_core::ids::SessionId;

/// 闸门对一次入站会话的判定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateDecision {
    /// 放行（服务端策略仍然生效）。
    Allow,
    /// 本地暂停中。
    Paused,
    /// 需要本机用户点一下确认。
    NeedsLocalConfirm,
}

/// 本地闸门状态机。
#[derive(Debug, Default)]
pub struct LocalGate {
    paused: bool,
    require_local_confirm: bool,
    pending: Option<SessionId>,
}

impl LocalGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// 一键暂停：之后所有入站会话都被本地拒绝。
    pub fn pause(&mut self) {
        self.paused = true;
        self.pending = None;
    }

    /// 恢复接收。
    pub fn resume(&mut self) {
        self.paused = false;
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// 是否要求本机二次确认（默认关闭）。
    pub fn set_require_local_confirm(&mut self, required: bool) {
        self.require_local_confirm = required;
        if !required {
            self.pending = None;
        }
    }

    pub fn requires_local_confirm(&self) -> bool {
        self.require_local_confirm
    }

    /// 入站会话到达时的判定；需要确认时把会话挂起。
    pub fn admit(&mut self, session: SessionId) -> GateDecision {
        if self.paused {
            return GateDecision::Paused;
        }
        if self.require_local_confirm {
            self.pending = Some(session);
            return GateDecision::NeedsLocalConfirm;
        }
        GateDecision::Allow
    }

    /// 用户点了「允许 / 拒绝」。只有挂起中的那次会话能被确认。
    pub fn confirm(&mut self, session: SessionId, approved: bool) -> Option<GateDecision> {
        if self.pending != Some(session) {
            return None;
        }
        self.pending = None;
        Some(if approved {
            GateDecision::Allow
        } else {
            GateDecision::Paused
        })
    }

    /// 当前挂起等待确认的会话。
    pub fn pending(&self) -> Option<SessionId> {
        self.pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_blocks_everything_until_resumed() {
        let mut gate = LocalGate::new();
        let session = SessionId::generate();
        assert_eq!(gate.admit(session), GateDecision::Allow);
        gate.pause();
        assert_eq!(gate.admit(session), GateDecision::Paused);
        gate.resume();
        assert_eq!(gate.admit(session), GateDecision::Allow);
    }

    #[test]
    fn local_confirm_gates_even_auto_approved_sessions() {
        let mut gate = LocalGate::new();
        gate.set_require_local_confirm(true);
        let session = SessionId::generate();
        assert_eq!(gate.admit(session), GateDecision::NeedsLocalConfirm);
        assert_eq!(gate.pending(), Some(session));
        assert_eq!(gate.confirm(session, true), Some(GateDecision::Allow));
        assert_eq!(gate.pending(), None);
    }

    #[test]
    fn rejecting_a_pending_session_does_not_affect_the_next_one() {
        let mut gate = LocalGate::new();
        gate.set_require_local_confirm(true);
        let first = SessionId::generate();
        let second = SessionId::generate();
        assert_eq!(gate.admit(first), GateDecision::NeedsLocalConfirm);
        assert_eq!(gate.confirm(first, false), Some(GateDecision::Paused));
        assert_eq!(gate.admit(second), GateDecision::NeedsLocalConfirm);
        assert_eq!(gate.confirm(second, true), Some(GateDecision::Allow));
    }

    #[test]
    fn confirming_an_unknown_session_is_a_no_op() {
        let mut gate = LocalGate::new();
        gate.set_require_local_confirm(true);
        let session = SessionId::generate();
        gate.admit(session);
        assert_eq!(gate.confirm(SessionId::generate(), true), None);
        assert_eq!(gate.pending(), Some(session));
    }
}
