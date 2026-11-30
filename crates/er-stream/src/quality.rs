//! 画质档位与降档策略（P7-T6）。
//!
//! 两条硬约束决定了设计：
//!
//! 1. **服务端是上限**：档位不能超过账号权益（`entitlements.max_height/max_fps/max_kbps`），
//!    客户端再怎么想也不能越过；
//! 2. **moonlight 没有运行时改码率的 API**：`STREAM_CONFIGURATION` 只在连接时生效。
//!    所以「运行中降档」在实现上是**用新档位重连**（见 ADR-0014），而不是偷偷改参数。
//!
//! 因此这里的职责是：给出档位、按权益裁剪、根据帧统计判断该不该降、给出下一档。

use crate::FrameStats;

/// 一档画质。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QualityProfile {
    pub name: &'static str,
    pub width: i32,
    pub height: i32,
    pub fps: i32,
    pub bitrate_kbps: i32,
}

impl QualityProfile {
    pub const ULTRA: Self = Self {
        name: "ultra",
        width: 2560,
        height: 1440,
        fps: 60,
        bitrate_kbps: 40_000,
    };
    pub const HIGH: Self = Self {
        name: "high",
        width: 1920,
        height: 1080,
        fps: 60,
        bitrate_kbps: 20_000,
    };
    pub const MEDIUM: Self = Self {
        name: "medium",
        width: 1920,
        height: 1080,
        fps: 30,
        bitrate_kbps: 12_000,
    };
    pub const LOW: Self = Self {
        name: "low",
        width: 1280,
        height: 720,
        fps: 30,
        bitrate_kbps: 6_000,
    };

    /// 从高到低的顺序（降档时按这个顺序退）。
    pub const LADDER: [Self; 4] = [Self::ULTRA, Self::HIGH, Self::MEDIUM, Self::LOW];

    /// 按服务端权益裁剪：分辨率、帧率、码率都不能超。
    ///
    /// 裁剪只降不升：如果账号上限比这档还低，就退到最接近的合法值。
    pub fn clamp_to(self, max_height: u32, max_fps: u32, max_kbps: u32) -> Self {
        let mut profile = self;
        if profile.height > max_height as i32 {
            profile.height = max_height as i32;
            // 保持 16:9 的宽度，避免画面被拉伸。
            profile.width = ((profile.height as f64 * 16.0 / 9.0).round() as i32).max(2);
        }
        if profile.fps > max_fps as i32 {
            profile.fps = max_fps as i32;
        }
        if profile.bitrate_kbps > max_kbps as i32 {
            profile.bitrate_kbps = max_kbps as i32;
        }
        profile
    }

    /// 下一档（已经在最低档则返回自己）。
    pub fn next_lower(self) -> Self {
        match self.name {
            "ultra" => Self::HIGH,
            "high" => Self::MEDIUM,
            "medium" => Self::LOW,
            _ => Self::LOW,
        }
    }

    pub fn is_lowest(self) -> bool {
        self.name == Self::LOW.name
    }
}

/// 降档判定阈值。
#[derive(Debug, Clone, Copy)]
pub struct DegradePolicy {
    /// 丢帧率超过它就降档（0.05 = 5%）。
    pub max_drop_ratio: f32,
    /// 帧间抖动超过它就降档（毫秒）。
    pub max_jitter_ms: f32,
}

impl Default for DegradePolicy {
    fn default() -> Self {
        Self {
            max_drop_ratio: 0.05,
            max_jitter_ms: 40.0,
        }
    }
}

/// 降档原因（进日志与诊断页）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DegradeReason {
    DroppedFrames,
    Jitter,
}

/// 画质控制器：持有当前档位，按统计决定是否退档。
#[derive(Debug, Clone)]
pub struct QualityController {
    current: QualityProfile,
    policy: DegradePolicy,
    degraded: u32,
}

impl QualityController {
    /// 用权益裁剪后的最高档作为起点。
    pub fn new(preferred: QualityProfile, max_height: u32, max_fps: u32, max_kbps: u32) -> Self {
        Self {
            current: preferred.clamp_to(max_height, max_fps, max_kbps),
            policy: DegradePolicy::default(),
            degraded: 0,
        }
    }

    pub fn current(&self) -> QualityProfile {
        self.current
    }

    pub fn degraded_steps(&self) -> u32 {
        self.degraded
    }

    /// 根据帧统计判断是否该降档。
    pub fn evaluate(&self, stats: FrameStats) -> Option<DegradeReason> {
        if self.current.is_lowest() {
            return None;
        }
        let total = stats.decoded + stats.dropped;
        if total > 0 {
            let ratio = stats.dropped as f32 / total as f32;
            if ratio > self.policy.max_drop_ratio {
                return Some(DegradeReason::DroppedFrames);
            }
        }
        if stats.jitter_ms > self.policy.max_jitter_ms {
            return Some(DegradeReason::Jitter);
        }
        None
    }

    /// 退一档；返回新档位，已经在最低档时返回 `None`（表示无可再退）。
    pub fn degrade(&mut self) -> Option<QualityProfile> {
        if self.current.is_lowest() {
            return None;
        }
        self.current = self.current.next_lower();
        self.degraded += 1;
        Some(self.current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(decoded: u64, dropped: u64, jitter_ms: f32) -> FrameStats {
        FrameStats {
            decoded,
            dropped,
            decode_ms_avg: 5.0,
            render_ms_avg: 2.0,
            jitter_ms,
        }
    }

    #[test]
    fn entitlements_cap_the_profile() {
        let clamped = QualityProfile::ULTRA.clamp_to(1080, 30, 10_000);
        assert_eq!(clamped.height, 1080);
        assert_eq!(clamped.width, 1920, "16:9 must be preserved");
        assert_eq!(clamped.fps, 30);
        assert_eq!(clamped.bitrate_kbps, 10_000);
    }

    #[test]
    fn a_profile_inside_the_entitlements_is_untouched() {
        let clamped = QualityProfile::HIGH.clamp_to(1440, 60, 40_000);
        assert_eq!(clamped, QualityProfile::HIGH);
    }

    #[test]
    fn the_ladder_walks_down_and_stops_at_the_bottom() {
        let mut controller = QualityController::new(QualityProfile::ULTRA, 1440, 60, 40_000);
        assert_eq!(controller.current().name, "ultra");
        assert_eq!(controller.degrade().map(|p| p.name), Some("high"));
        assert_eq!(controller.degrade().map(|p| p.name), Some("medium"));
        assert_eq!(controller.degrade().map(|p| p.name), Some("low"));
        assert_eq!(controller.degrade(), None, "bottom of the ladder");
        assert_eq!(controller.degraded_steps(), 3);
    }

    #[test]
    fn dropped_frames_and_jitter_both_trigger_a_degrade() {
        let controller = QualityController::new(QualityProfile::HIGH, 1440, 60, 40_000);
        // 10% 丢帧，明显超过 5% 阈值（恰好等于阈值不算超标）。
        assert_eq!(
            controller.evaluate(stats(90, 10, 5.0)),
            Some(DegradeReason::DroppedFrames)
        );
        assert_eq!(
            controller.evaluate(stats(95, 5, 5.0)),
            None,
            "exactly at the threshold must not degrade"
        );
        assert_eq!(
            controller.evaluate(stats(100, 0, 60.0)),
            Some(DegradeReason::Jitter)
        );
        assert_eq!(controller.evaluate(stats(100, 0, 5.0)), None);
    }

    #[test]
    fn the_lowest_profile_never_asks_to_degrade_again() {
        let controller = QualityController::new(QualityProfile::LOW, 1440, 60, 40_000);
        assert_eq!(controller.evaluate(stats(10, 10, 500.0)), None);
    }
}
