//! 性能预算与判定（P8-T13）。
//!
//! 预算写死在代码里，**不是文档里的口号**：
//! 冷启动 ≤ 2s、远控中内存 ≤ 300MB、空闲 CPU < 2%。
//!
//! 这里只做「拿到的数字合不合格」的判定；数字从哪来由测量方决定
//! （macOS 用 `ps` 取 RSS/CPU，冷启动用「进程起来到能响应」的墙钟时间）。
//! 判定器独立出来的原因：**预算改了要立刻能被所有测量复用**，不能每份报告各写一套阈值。

/// 预算（来自计划 P8-T13）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Budgets {
    /// 冷启动上限（毫秒）。
    pub cold_start_ms: u64,
    /// 远控中内存上限（MB）。
    pub memory_mb: f64,
    /// 空闲 CPU 上限（百分比）。
    pub idle_cpu_percent: f64,
}

impl Default for Budgets {
    fn default() -> Self {
        Self {
            cold_start_ms: 2_000,
            memory_mb: 300.0,
            idle_cpu_percent: 2.0,
        }
    }
}

/// 一次测量结果。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measurement {
    pub cold_start_ms: u64,
    pub memory_mb: f64,
    pub idle_cpu_percent: f64,
}

/// 超预算的项。
#[derive(Debug, Clone, PartialEq)]
pub struct Violation {
    /// `cold_start` / `memory` / `idle_cpu`。
    pub metric: &'static str,
    pub actual: f64,
    pub limit: f64,
}

impl Violation {
    /// 超了多少（百分比，四舍五入到一位）。
    pub fn over_percent(&self) -> f64 {
        if self.limit <= 0.0 {
            return 0.0;
        }
        ((self.actual - self.limit) / self.limit * 100.0 * 10.0).round() / 10.0
    }

    /// 给报告看的一句话。
    pub fn describe(&self) -> String {
        format!(
            "{} 超预算：实测 {:.1} > 上限 {:.1}（+{:.1}%）",
            self.metric,
            self.actual,
            self.limit,
            self.over_percent()
        )
    }
}

/// 判定：返回所有超预算项（空表示全部合格）。
///
/// 恰好等于上限算**合格**：预算写的是「≤」，不是「<」。
pub fn evaluate(measurement: &Measurement, budgets: &Budgets) -> Vec<Violation> {
    let mut violations = Vec::new();
    if measurement.cold_start_ms as f64 > budgets.cold_start_ms as f64 {
        violations.push(Violation {
            metric: "cold_start",
            actual: measurement.cold_start_ms as f64,
            limit: budgets.cold_start_ms as f64,
        });
    }
    if measurement.memory_mb > budgets.memory_mb {
        violations.push(Violation {
            metric: "memory",
            actual: measurement.memory_mb,
            limit: budgets.memory_mb,
        });
    }
    if measurement.idle_cpu_percent > budgets.idle_cpu_percent {
        violations.push(Violation {
            metric: "idle_cpu",
            actual: measurement.idle_cpu_percent,
            limit: budgets.idle_cpu_percent,
        });
    }
    violations
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_within_budget_pass() {
        let measurement = Measurement {
            cold_start_ms: 1_200,
            memory_mb: 180.0,
            idle_cpu_percent: 0.8,
        };
        assert!(evaluate(&measurement, &Budgets::default()).is_empty());
    }

    #[test]
    fn exceeding_a_budget_is_reported_with_the_margin() {
        let measurement = Measurement {
            cold_start_ms: 3_000,
            memory_mb: 420.0,
            idle_cpu_percent: 0.5,
        };
        let violations = evaluate(&measurement, &Budgets::default());
        assert_eq!(violations.len(), 2, "{violations:?}");
        let cold = violations
            .iter()
            .find(|v| v.metric == "cold_start")
            .unwrap();
        assert_eq!(cold.over_percent(), 50.0);
        let memory = violations.iter().find(|v| v.metric == "memory").unwrap();
        assert_eq!(memory.over_percent(), 40.0);
        assert!(cold.describe().contains("cold_start"));
    }

    #[test]
    fn exactly_at_the_limit_still_passes() {
        // 预算写的是 ≤：贴着上限不该被判失败，否则报告会天天红。
        let measurement = Measurement {
            cold_start_ms: 2_000,
            memory_mb: 300.0,
            idle_cpu_percent: 2.0,
        };
        assert!(evaluate(&measurement, &Budgets::default()).is_empty());
    }

    #[test]
    fn a_zero_limit_does_not_divide_by_zero() {
        let budgets = Budgets {
            cold_start_ms: 0,
            memory_mb: 0.0,
            idle_cpu_percent: 0.0,
        };
        let measurement = Measurement {
            cold_start_ms: 10,
            memory_mb: 1.0,
            idle_cpu_percent: 0.1,
        };
        let violations = evaluate(&measurement, &budgets);
        assert_eq!(violations.len(), 3);
        assert!(violations.iter().all(|v| v.over_percent().is_finite()));
    }
}
