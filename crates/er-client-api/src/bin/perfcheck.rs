//! 性能预算判定器（P8-T13）。
//!
//! 用法：
//! ```text
//! perfcheck <measurement.json>
//! ```
//! 输入示例：`{ "cold_start_ms": 1200, "memory_mb": 180.0, "idle_cpu_percent": 0.8 }`
//! 退出码：0 全部合格；1 有超预算项；2 输入读不懂。
//!
//! 为什么要独立成命令：报告里的数字必须能**被机器判定**，否则「我看还行」就成了标准。

use er_client_api::perf::{evaluate, Budgets, Measurement};

fn main() {
    let path = match std::env::args().nth(1) {
        Some(path) => path,
        None => {
            eprintln!("用法：perfcheck <measurement.json>");
            std::process::exit(2);
        }
    };

    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(err) => {
            eprintln!("读不到 {path}：{err}");
            std::process::exit(2);
        }
    };

    #[derive(serde::Deserialize)]
    struct Input {
        cold_start_ms: u64,
        memory_mb: f64,
        idle_cpu_percent: f64,
    }

    let input: Input = match serde_json::from_str(&raw) {
        Ok(input) => input,
        Err(err) => {
            eprintln!("输入不是合法 JSON：{err}");
            std::process::exit(2);
        }
    };

    let measurement = Measurement {
        cold_start_ms: input.cold_start_ms,
        memory_mb: input.memory_mb,
        idle_cpu_percent: input.idle_cpu_percent,
    };
    let budgets = Budgets::default();
    let violations = evaluate(&measurement, &budgets);

    if violations.is_empty() {
        println!(
            "✅ 全部合格：冷启动 {}ms ≤ {}ms，内存 {:.0}MB ≤ {:.0}MB，空闲 CPU {:.1}% < {:.1}%",
            measurement.cold_start_ms,
            budgets.cold_start_ms,
            measurement.memory_mb,
            budgets.memory_mb,
            measurement.idle_cpu_percent,
            budgets.idle_cpu_percent
        );
        return;
    }

    for violation in &violations {
        println!("❌ {}", violation.describe());
    }
    std::process::exit(1);
}
