//! Path health, quality scoring and latency budget.
//!
//! The UI must never invent numbers: every value here comes from measured
//! probes or from the receiver feedback, and each snapshot records whether the
//! path is currently direct or relayed.

use er_proto::api::CandidateDto;
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathKind {
    Direct,
    Relay,
}

impl PathKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PathKind::Direct => "direct",
            PathKind::Relay => "relay",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathState {
    Probing,
    Connected,
    Degraded,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PathSnapshot {
    pub kind: PathKind,
    pub state: PathState,
    pub rtt_ms: f32,
    pub jitter_ms: f32,
    pub loss_permille: u16,
    /// 0-100 quality score derived from rtt, jitter and loss.
    pub score: u8,
    pub label: String,
}

impl PathSnapshot {
    /// Quality label shown in the connection HUD.
    pub fn label_for(score: u8) -> String {
        match score {
            85..=100 => "excellent",
            70..=84 => "good",
            50..=69 => "fair",
            _ => "poor",
        }
        .to_string()
    }
}

/// EWMA health monitor driven by probe replies.
#[derive(Debug, Clone)]
pub struct HealthMonitor {
    interval: Duration,
    fail_threshold: u32,
    state: PathState,
    rtt_us: f64,
    jitter_us: f64,
    consecutive_failures: u32,
    probes_sent: u64,
    probes_lost: u64,
    last_reply: Option<Instant>,
}

impl HealthMonitor {
    pub fn new(interval: Duration, fail_threshold: u32) -> Self {
        Self {
            interval,
            fail_threshold: fail_threshold.max(1),
            state: PathState::Probing,
            rtt_us: 0.0,
            jitter_us: 0.0,
            consecutive_failures: 0,
            probes_sent: 0,
            probes_lost: 0,
            last_reply: None,
        }
    }

    pub fn state(&self) -> PathState {
        self.state
    }

    pub fn interval(&self) -> Duration {
        self.interval
    }

    pub fn mark_probe_sent(&mut self) {
        self.probes_sent += 1;
    }

    /// Record a successful probe reply (RFC 3550 style jitter estimate).
    pub fn on_reply(&mut self, rtt: Duration, now: Instant) {
        let sample = rtt.as_micros() as f64;
        if self.last_reply.is_none() {
            self.rtt_us = sample;
        } else {
            self.rtt_us = self.rtt_us * 0.875 + sample * 0.125;
        }
        if self.last_reply.is_some() {
            let delta = sample - self.rtt_us;
            self.jitter_us = self.jitter_us * 0.875 + delta.abs() * 0.125;
        }
        self.last_reply = Some(now);
        self.consecutive_failures = 0;
        self.state = if self.jitter_us > 40_000.0 || self.rtt_us > 200_000.0 {
            PathState::Degraded
        } else {
            PathState::Connected
        };
    }

    /// Record a probe timeout.
    pub fn on_timeout(&mut self) {
        self.probes_lost += 1;
        self.consecutive_failures += 1;
        if self.consecutive_failures >= self.fail_threshold {
            self.state = PathState::Failed;
        } else if self.state != PathState::Probing {
            self.state = PathState::Degraded;
        }
    }

    pub fn is_dead(&self) -> bool {
        self.state == PathState::Failed
    }

    pub fn rtt(&self) -> Duration {
        Duration::from_micros(self.rtt_us as u64)
    }

    pub fn jitter(&self) -> Duration {
        Duration::from_micros(self.jitter_us as u64)
    }

    pub fn loss_permille(&self) -> u16 {
        if self.probes_sent == 0 {
            return 0;
        }
        ((self.probes_lost * 1000) / self.probes_sent).min(1000) as u16
    }

    pub fn snapshot(&self, kind: PathKind) -> PathSnapshot {
        let score = quality_score(self.rtt_us, self.jitter_us, self.loss_permille());
        PathSnapshot {
            kind,
            state: self.state,
            rtt_ms: (self.rtt_us / 1000.0) as f32,
            jitter_ms: (self.jitter_us / 1000.0) as f32,
            loss_permille: self.loss_permille(),
            score,
            label: PathSnapshot::label_for(score),
        }
    }
}

/// Combine latency, jitter and loss into a 0-100 score.
pub fn quality_score(rtt_us: f64, jitter_us: f64, loss_permille: u16) -> u8 {
    // Latency: full marks below 20 ms, zero at 300 ms.
    let rtt_factor = (1.0 - ((rtt_us / 1000.0 - 20.0) / 280.0)).clamp(0.0, 1.0);
    // Jitter: full marks below 5 ms, zero at 60 ms.
    let jitter_factor = (1.0 - ((jitter_us / 1000.0 - 5.0) / 55.0)).clamp(0.0, 1.0);
    // Loss: zero at 5% loss.
    let loss_factor = (1.0 - (loss_permille as f64 / 50.0)).clamp(0.0, 1.0);
    let score = 100.0 * (0.45 * rtt_factor + 0.25 * jitter_factor + 0.30 * loss_factor);
    score.round().clamp(0.0, 100.0) as u8
}

/// End-to-end latency budget. All values are measured, never assumed.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct LatencyBudget {
    pub capture_ms: f32,
    pub encode_ms: f32,
    pub network_ms: f32,
    pub jitter_buffer_ms: f32,
    pub decode_ms: f32,
    pub render_ms: f32,
    pub input_ms: f32,
}

impl LatencyBudget {
    /// Total glass-to-glass estimate, excluding the input leg (which is reported
    /// separately because it only matters for interactive control).
    pub fn total_ms(&self) -> f32 {
        self.capture_ms
            + self.encode_ms
            + self.network_ms
            + self.jitter_buffer_ms
            + self.decode_ms
            + self.render_ms
    }

    /// Control loop latency: input leg plus the full video path.
    pub fn control_loop_ms(&self) -> f32 {
        self.total_ms() + self.input_ms
    }

    /// The largest contributor, which is what the diagnostics page highlights.
    pub fn dominant_stage(&self) -> (&'static str, f32) {
        let stages = [
            ("capture", self.capture_ms),
            ("encode", self.encode_ms),
            ("network", self.network_ms),
            ("jitter buffer", self.jitter_buffer_ms),
            ("decode", self.decode_ms),
            ("render", self.render_ms),
        ];
        let mut best = stages[0];
        for stage in &stages[1..] {
            if stage.1 > best.1 {
                best = *stage;
            }
        }
        best
    }
}

/// Choose a candidate pair to probe first.
///
/// Higher priority wins, with IPv4 preferred over IPv6 when priorities tie
/// (IPv4 traversal is still more reliable in practice).
pub fn order_candidates(candidates: &[CandidateDto]) -> Vec<CandidateDto> {
    let mut out = candidates.to_vec();
    out.sort_by(|a, b| {
        b.priority
            .cmp(&a.priority)
            .then_with(|| ip_kind_rank(&a.address).cmp(&ip_kind_rank(&b.address)))
            .then_with(|| a.address.cmp(&b.address))
    });
    out
}

fn ip_kind_rank(address: &str) -> u8 {
    match address.parse::<std::net::SocketAddr>() {
        Ok(std::net::SocketAddr::V4(_)) => 0,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_marks_connected_after_reply() {
        let mut monitor = HealthMonitor::new(Duration::from_millis(500), 3);
        assert_eq!(monitor.state(), PathState::Probing);
        monitor.mark_probe_sent();
        monitor.on_reply(Duration::from_millis(18), Instant::now());
        assert_eq!(monitor.state(), PathState::Connected);
        let snap = monitor.snapshot(PathKind::Direct);
        assert!(snap.rtt_ms >= 17.0 && snap.rtt_ms <= 19.0);
        assert_eq!(snap.kind, PathKind::Direct);
        assert!(snap.score > 70);
    }

    #[test]
    fn monitor_declares_path_dead_after_threshold() {
        let mut monitor = HealthMonitor::new(Duration::from_millis(500), 3);
        monitor.mark_probe_sent();
        monitor.on_reply(Duration::from_millis(10), Instant::now());
        for _ in 0..2 {
            monitor.mark_probe_sent();
            monitor.on_timeout();
            assert_eq!(monitor.state(), PathState::Degraded);
        }
        monitor.mark_probe_sent();
        monitor.on_timeout();
        assert!(monitor.is_dead());
        assert!(monitor.loss_permille() > 500);
    }

    #[test]
    fn recovery_resets_failures() {
        let mut monitor = HealthMonitor::new(Duration::from_millis(500), 2);
        monitor.on_timeout();
        monitor.on_timeout();
        assert!(monitor.is_dead());
        monitor.mark_probe_sent();
        monitor.on_reply(Duration::from_millis(12), Instant::now());
        assert_eq!(monitor.state(), PathState::Connected);
    }

    #[test]
    fn high_latency_is_degraded() {
        let mut monitor = HealthMonitor::new(Duration::from_millis(500), 3);
        monitor.on_reply(Duration::from_millis(250), Instant::now());
        assert_eq!(monitor.state(), PathState::Degraded);
    }

    #[test]
    fn quality_score_monotonic_in_loss() {
        let good = quality_score(10_000.0, 1_000.0, 0);
        let medium = quality_score(10_000.0, 1_000.0, 20);
        let bad = quality_score(10_000.0, 1_000.0, 50);
        assert_eq!(good, 100);
        assert!(good > medium);
        assert!(medium > bad);
        // At 5% loss the loss term is exhausted but the rest of the budget stays.
        assert_eq!(bad, 70);
        // Everything terrible collapses to zero.
        assert_eq!(quality_score(400_000.0, 100_000.0, 200), 0);
    }

    #[test]
    fn quality_score_monotonic_in_latency() {
        let fast = quality_score(20_000.0, 1_000.0, 0);
        let slow = quality_score(150_000.0, 1_000.0, 0);
        assert!(fast > slow);
    }

    #[test]
    fn latency_budget_totals() {
        let budget = LatencyBudget {
            capture_ms: 3.0,
            encode_ms: 5.0,
            network_ms: 12.0,
            jitter_buffer_ms: 8.0,
            decode_ms: 4.0,
            render_ms: 2.0,
            input_ms: 20.0,
        };
        assert!((budget.total_ms() - 34.0).abs() < f32::EPSILON);
        assert!((budget.control_loop_ms() - 54.0).abs() < f32::EPSILON);
        assert_eq!(budget.dominant_stage().0, "network");
    }

    #[test]
    fn candidate_ordering_prefers_ipv4_then_priority() {
        let candidates = vec![
            CandidateDto {
                kind: "relay".into(),
                address: "[2001:db8::1]:5000".into(),
                priority: 10,
                protocol: "udp".into(),
                related: None,
            },
            CandidateDto {
                kind: "host".into(),
                address: "[2001:db8::2]:5001".into(),
                priority: 100,
                protocol: "udp".into(),
                related: None,
            },
            CandidateDto {
                kind: "host".into(),
                address: "10.0.0.2:5002".into(),
                priority: 100,
                protocol: "udp".into(),
                related: None,
            },
        ];
        let ordered = order_candidates(&candidates);
        assert_eq!(ordered[0].address, "10.0.0.2:5002");
        assert_eq!(ordered[2].kind, "relay");
    }
}
