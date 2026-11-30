//! 首帧链路埋点（P7-T7）。
//!
//! 需求 §9 要求「局域网首帧 ≤1.5s」，但只说总时长没用——必须知道慢在哪一段。
//! 这里把链路拆成四个里程碑：
//!
//! ```text
//! 点击 ──▶ 已连接 ──▶ 收到关键帧 ──▶ 解出首帧 ──▶ 渲染上屏
//!        connect      keyframe        decode        render
//! ```
//!
//! 每个里程碑只记第一次，重复上报不会覆盖（首帧就是首帧）。

use std::time::Instant;

/// 链路阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Milestone {
    Click,
    Connected,
    FirstKeyframe,
    FirstDecode,
    FirstRender,
}

impl Milestone {
    fn index(self) -> usize {
        match self {
            Milestone::Click => 0,
            Milestone::Connected => 1,
            Milestone::FirstKeyframe => 2,
            Milestone::FirstDecode => 3,
            Milestone::FirstRender => 4,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Milestone::Click => "click",
            Milestone::Connected => "connected",
            Milestone::FirstKeyframe => "first_keyframe",
            Milestone::FirstDecode => "first_decode",
            Milestone::FirstRender => "first_render",
        }
    }
}

/// 首帧链路记录器。
#[derive(Debug)]
pub struct FirstFrameTracker {
    started: Instant,
    marks: [Option<u128>; 5],
}

impl Default for FirstFrameTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl FirstFrameTracker {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
            marks: [None; 5],
        }
    }

    /// 记一个里程碑；已经记过就忽略（保留第一次）。
    pub fn mark(&mut self, milestone: Milestone) {
        let slot = &mut self.marks[milestone.index()];
        if slot.is_none() {
            *slot = Some(self.started.elapsed().as_micros());
        }
    }

    /// 某个里程碑的绝对耗时（微秒，从点击算起）。
    pub fn at(&self, milestone: Milestone) -> Option<u64> {
        self.marks[milestone.index()].map(|value| value as u64)
    }

    /// 两段里程碑之间的耗时；任一未到达则返回 `None`。
    pub fn between(&self, from: Milestone, to: Milestone) -> Option<u64> {
        match (self.at(from), self.at(to)) {
            (Some(from), Some(to)) if to >= from => Some(to - from),
            _ => None,
        }
    }

    /// 从点击到首帧渲染的总耗时（微秒）。
    pub fn total_us(&self) -> Option<u64> {
        self.between(Milestone::Click, Milestone::FirstRender)
    }

    /// 是否已经上屏。
    pub fn is_complete(&self) -> bool {
        self.at(Milestone::FirstRender).is_some()
    }

    /// 一行诊断文本（进日志/诊断页）。
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        for milestone in [
            Milestone::Connected,
            Milestone::FirstKeyframe,
            Milestone::FirstDecode,
            Milestone::FirstRender,
        ] {
            if let Some(value) = self.at(milestone) {
                parts.push(format!("{}={}ms", milestone.label(), value / 1000));
            }
        }
        if parts.is_empty() {
            "no milestones yet".to_string()
        } else {
            parts.join(" ")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn milestones_are_monotonic_and_first_wins() {
        let mut tracker = FirstFrameTracker::new();
        tracker.mark(Milestone::Click);
        std::thread::sleep(Duration::from_millis(2));
        tracker.mark(Milestone::Connected);
        let connected = tracker.at(Milestone::Connected).expect("connected");
        // 重复标记不覆盖。
        std::thread::sleep(Duration::from_millis(2));
        tracker.mark(Milestone::Connected);
        assert_eq!(tracker.at(Milestone::Connected), Some(connected));
        assert!(connected >= 2_000, "connected at {connected}us");
    }

    #[test]
    fn segments_and_total_are_consistent() {
        let mut tracker = FirstFrameTracker::new();
        tracker.mark(Milestone::Click);
        std::thread::sleep(Duration::from_millis(1));
        tracker.mark(Milestone::Connected);
        std::thread::sleep(Duration::from_millis(1));
        tracker.mark(Milestone::FirstKeyframe);
        tracker.mark(Milestone::FirstDecode);
        tracker.mark(Milestone::FirstRender);

        let connect = tracker
            .between(Milestone::Click, Milestone::Connected)
            .unwrap();
        let keyframe = tracker
            .between(Milestone::Connected, Milestone::FirstKeyframe)
            .unwrap();
        let total = tracker.total_us().unwrap();
        assert!(total >= connect + keyframe);
        assert!(tracker.is_complete());
        assert!(tracker.summary().contains("first_render="));
    }

    #[test]
    fn an_unfinished_chain_has_no_total() {
        let mut tracker = FirstFrameTracker::new();
        tracker.mark(Milestone::Click);
        tracker.mark(Milestone::Connected);
        assert!(tracker.total_us().is_none());
        assert!(!tracker.is_complete());
        assert!(tracker
            .between(Milestone::Connected, Milestone::FirstRender)
            .is_none());
    }
}
