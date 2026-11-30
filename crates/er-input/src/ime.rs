//! 输入法（IME）组合状态机（P8-T6 的纯逻辑部分）。
//!
//! 远控里最容易写错的一块：**预编辑（preedit）不是文本**。
//! 用户敲 `ni` 时输入法先给出候选 `你`，这时候把 `ni` 当按键发过去、
//! 再把 `你` 当文本发一遍，被控端就会出现「ni你」这种重复字。
//!
//! 所以这一层的职责是：把平台输入法回调翻译成**恰好一次**的提交：
//!
//! | 平台回调 | 这里产出 |
//! |---|---|
//! | 组合开始 / 预编辑变化 | `ImeAction::Preedit`（只给远端显示，不落文本） |
//! | 提交 | `ImeAction::Commit`（**唯一**会产生文本的动作） |
//! | 取消 | `ImeAction::None`（预编辑**丢弃**，不提交） |
//!
//! 另有一条时序坑：macOS 的提交回调可能在取消之后才到（回调队列乱序）。
//! 每次组合带一个 `generation`，**旧世代的提交一律丢弃**——否则用户按了 Esc 取消，
//! 过一会儿屏幕上自己冒出字来。
//!
//! 这一层不碰平台 API，可以在没有真机的环境里完整测。

/// 输入法组合的当前阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImeState {
    /// 没有正在进行的组合。
    Idle,
    /// 正在组合（预编辑内容可能还在变）。
    Composing,
}

/// 状态机对外的产出。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImeAction {
    /// 什么都不用做（重复的预编辑、被丢弃的旧世代提交、取消）。
    None,
    /// 把预编辑内容发给被控端**显示**（不插入文本）。
    Preedit(String),
    /// 把文本插入被控端的光标位置——**唯一**会产生文本的动作。
    Commit(String),
}

/// 输入法组合状态机。
#[derive(Debug)]
pub struct ImeComposer {
    state: ImeState,
    /// 当前组合的世代号。每开始一次组合加一；取消/提交后旧的提交回调带着旧号。
    generation: u64,
    /// 上一次发出的预编辑内容，用来吞掉「内容没变」的重复回调。
    last_preedit: String,
}

impl Default for ImeComposer {
    fn default() -> Self {
        Self::new()
    }
}

impl ImeComposer {
    pub fn new() -> Self {
        Self {
            state: ImeState::Idle,
            generation: 0,
            last_preedit: String::new(),
        }
    }

    pub fn state(&self) -> ImeState {
        self.state
    }

    /// 当前组合的世代号。提交回调要把它带回来（见 [Self::commit]）。
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// 组合开始（或预编辑内容变化）。
    ///
    /// 从 `Idle` 进来会开一个新世代。内容与上次相同则返回 [ImeAction::None]，
    /// 免得远端被同一串候选刷屏。
    pub fn preedit(&mut self, text: impl Into<String>) -> ImeAction {
        let text = text.into();
        if self.state == ImeState::Idle {
            self.generation = self.generation.wrapping_add(1);
            self.state = ImeState::Composing;
            self.last_preedit.clear();
        }
        // 空预编辑等于「组合结束但没有提交」：用户可能把候选删光了。
        if text.is_empty() {
            self.reset();
            return ImeAction::None;
        }
        if text == self.last_preedit {
            return ImeAction::None;
        }
        self.last_preedit = text.clone();
        ImeAction::Preedit(text)
    }

    /// 提交文本。
    ///
    /// `generation` 是发起这次提交的回调所属的世代。与当前世代不符说明
    /// 它是取消之后才到的旧回调，**丢弃**——否则用户按了 Esc 也会冒出字来。
    ///
    /// 允许在 `Idle` 直接提交：部分输入法（手写、语音、粘贴式输入）不走组合。
    pub fn commit(&mut self, text: impl Into<String>, generation: u64) -> ImeAction {
        let text = text.into();
        if generation != self.generation {
            return ImeAction::None;
        }
        self.reset();
        if text.is_empty() {
            return ImeAction::None;
        }
        ImeAction::Commit(text)
    }

    /// 取消组合（Esc）。预编辑内容**丢弃**，不提交。
    ///
    /// 世代号会前进，所以取消之后才到的提交回调会被 [Self::commit] 丢掉。
    pub fn cancel(&mut self) -> ImeAction {
        self.reset();
        ImeAction::None
    }

    fn reset(&mut self) {
        self.state = ImeState::Idle;
        self.last_preedit.clear();
        // 关键：取消/提交后世代必须变，否则旧提交回调会被当成当前世代。
        self.generation = self.generation.wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preedit_is_never_committed_as_text() {
        let mut ime = ImeComposer::new();
        assert_eq!(ime.preedit("ni"), ImeAction::Preedit("ni".into()));
        assert_eq!(ime.preedit("niha"), ImeAction::Preedit("niha".into()));
        let gen = ime.generation();
        assert_eq!(ime.commit("你好", gen), ImeAction::Commit("你好".into()));
        assert_eq!(ime.state(), ImeState::Idle);
    }

    #[test]
    fn an_unchanged_preedit_is_not_resent() {
        let mut ime = ImeComposer::new();
        assert_eq!(ime.preedit("ni"), ImeAction::Preedit("ni".into()));
        assert_eq!(
            ime.preedit("ni"),
            ImeAction::None,
            "内容没变就别再发一遍，远端候选框会被刷"
        );
    }

    #[test]
    fn cancelling_discards_the_preedit() {
        let mut ime = ImeComposer::new();
        ime.preedit("nihao");
        assert_eq!(ime.cancel(), ImeAction::None);
        assert_eq!(ime.state(), ImeState::Idle);
    }

    /// 取消之后才到的提交回调必须丢掉——否则用户按了 Esc，过一会儿自己冒出字。
    #[test]
    fn a_commit_from_a_cancelled_composition_is_dropped() {
        let mut ime = ImeComposer::new();
        ime.preedit("nihao");
        let stale = ime.generation();
        ime.cancel();
        assert_eq!(
            ime.commit("你好", stale),
            ImeAction::None,
            "旧世代的提交不能落文本"
        );
    }

    #[test]
    fn an_empty_preedit_ends_the_composition_without_committing() {
        let mut ime = ImeComposer::new();
        ime.preedit("ni");
        assert_eq!(ime.preedit(""), ImeAction::None);
        assert_eq!(ime.state(), ImeState::Idle);
    }

    #[test]
    fn some_imes_commit_without_composing() {
        let mut ime = ImeComposer::new();
        // 手写/语音/粘贴式输入直接给结果，没有组合阶段。
        let gen = ime.generation();
        assert_eq!(
            ime.commit("直接上屏", gen),
            ImeAction::Commit("直接上屏".into())
        );
    }

    #[test]
    fn an_empty_commit_does_nothing() {
        let mut ime = ImeComposer::new();
        let gen = ime.generation();
        assert_eq!(ime.commit("", gen), ImeAction::None);
        assert_eq!(ime.state(), ImeState::Idle);
    }

    /// 两次连续组合：第二次的提交不能用第一次的世代号。
    #[test]
    fn generations_advance_between_compositions() {
        let mut ime = ImeComposer::new();
        ime.preedit("a");
        let first = ime.generation();
        ime.commit("啊", first);
        ime.preedit("b");
        assert_ne!(ime.generation(), first);
        assert_eq!(
            ime.commit("波", first),
            ImeAction::None,
            "上一轮的世代号不能再用来提交"
        );
    }
}
