//! Lightweight, lock-free pipeline counters.
//!
//! Every stage owns its counters and hands out cheap snapshots. Counters are
//! monolithically increasing; rate helpers divide by the observed wall-clock
//! span so a snapshot taken twice yields a meaningful fps.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

#[derive(Debug)]
struct CaptureCounters {
    frames: AtomicU64,
    dropped: AtomicU64,
    total_us: AtomicU64,
    last_us: AtomicU64,
    max_us: AtomicU64,
    first_at_us: AtomicU64,
    last_at_us: AtomicU64,
    target_fps: u32,
    started: Instant,
}

/// Counters shared by a capture source and its consumers.
#[derive(Debug, Clone)]
pub struct CaptureMetrics {
    inner: Arc<CaptureCounters>,
}

/// Immutable view of [`CaptureMetrics`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CaptureMetricsSnapshot {
    pub frames_captured: u64,
    pub frames_dropped: u64,
    pub total_capture_us: u64,
    pub last_capture_us: u64,
    pub max_capture_us: u64,
    pub observed_span_us: u64,
    pub target_fps: u32,
}

impl CaptureMetricsSnapshot {
    /// Mean time spent waiting for one frame.
    pub fn average_capture_us(&self) -> u64 {
        self.total_capture_us
            .checked_div(self.frames_captured.max(1))
            .unwrap_or(0)
    }

    /// Delivered frames per second over the observed span.
    pub fn effective_fps(&self) -> f64 {
        if self.observed_span_us == 0 {
            return 0.0;
        }
        self.frames_captured as f64 * 1_000_000.0 / self.observed_span_us as f64
    }
}

impl CaptureMetrics {
    pub fn new(target_fps: u32) -> Self {
        Self {
            inner: Arc::new(CaptureCounters {
                frames: AtomicU64::new(0),
                dropped: AtomicU64::new(0),
                total_us: AtomicU64::new(0),
                last_us: AtomicU64::new(0),
                max_us: AtomicU64::new(0),
                first_at_us: AtomicU64::new(0),
                last_at_us: AtomicU64::new(0),
                target_fps: target_fps.max(1),
                started: Instant::now(),
            }),
        }
    }

    /// Record one delivered frame: `latency_us` is how long the read blocked,
    /// `timestamp_us` is the frame's capture timestamp on the source clock.
    pub fn record_frame(&self, latency_us: u64, timestamp_us: u64) {
        let c = &self.inner;
        let index = c.frames.fetch_add(1, Ordering::Relaxed);
        if index == 0 {
            c.first_at_us.store(timestamp_us, Ordering::Relaxed);
        }
        c.last_at_us.store(timestamp_us, Ordering::Relaxed);
        c.total_us.fetch_add(latency_us, Ordering::Relaxed);
        c.last_us.store(latency_us, Ordering::Relaxed);
        c.max_us.fetch_max(latency_us, Ordering::Relaxed);
    }

    /// Record frames that were produced by the device but never delivered.
    pub fn record_dropped(&self, count: u64) {
        self.inner.dropped.fetch_add(count, Ordering::Relaxed);
    }

    pub fn frames(&self) -> u64 {
        self.inner.frames.load(Ordering::Relaxed)
    }

    pub fn snapshot(&self) -> CaptureMetricsSnapshot {
        let c = &self.inner;
        let first = c.first_at_us.load(Ordering::Relaxed);
        let last = c.last_at_us.load(Ordering::Relaxed);
        CaptureMetricsSnapshot {
            frames_captured: c.frames.load(Ordering::Relaxed),
            frames_dropped: c.dropped.load(Ordering::Relaxed),
            total_capture_us: c.total_us.load(Ordering::Relaxed),
            last_capture_us: c.last_us.load(Ordering::Relaxed),
            max_capture_us: c.max_us.load(Ordering::Relaxed),
            observed_span_us: last.saturating_sub(first),
            target_fps: c.target_fps,
        }
    }

    /// Wall-clock age of the metric set, useful when no frame arrived yet.
    pub fn elapsed(&self) -> std::time::Duration {
        self.inner.started.elapsed()
    }
}

#[derive(Debug)]
struct EncoderCounters {
    frames_in: AtomicU64,
    frames_out: AtomicU64,
    dropped: AtomicU64,
    bytes_in: AtomicU64,
    bytes_out: AtomicU64,
    keyframes: AtomicU64,
    total_encode_us: AtomicU64,
    last_encode_us: AtomicU64,
    max_encode_us: AtomicU64,
    restarts: AtomicU64,
    started: Instant,
}

/// Counters for a video or audio encoder.
#[derive(Debug, Clone)]
pub struct EncoderMetrics {
    inner: Arc<EncoderCounters>,
}

/// Immutable view of [`EncoderMetrics`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EncoderMetricsSnapshot {
    pub frames_in: u64,
    pub frames_out: u64,
    pub frames_dropped: u64,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub keyframes: u64,
    pub total_encode_us: u64,
    pub last_encode_us: u64,
    pub max_encode_us: u64,
    pub restarts: u64,
    pub elapsed_us: u64,
}

impl EncoderMetricsSnapshot {
    pub fn average_encode_us(&self) -> u64 {
        self.total_encode_us
            .checked_div(self.frames_in.max(1))
            .unwrap_or(0)
    }

    /// Encode throughput measured on produced frames.
    pub fn effective_fps(&self) -> f64 {
        if self.elapsed_us == 0 {
            return 0.0;
        }
        self.frames_out as f64 * 1_000_000.0 / self.elapsed_us as f64
    }

    /// Output bitrate in kbit/s.
    pub fn bitrate_kbps(&self) -> f64 {
        if self.elapsed_us == 0 {
            return 0.0;
        }
        self.bytes_out as f64 * 8.0 * 1_000.0 / self.elapsed_us as f64
    }

    /// Compression ratio; zero when nothing was fed.
    pub fn compression_ratio(&self) -> f64 {
        if self.bytes_out == 0 {
            return 0.0;
        }
        self.bytes_in as f64 / self.bytes_out as f64
    }
}

impl EncoderMetrics {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(EncoderCounters {
                frames_in: AtomicU64::new(0),
                frames_out: AtomicU64::new(0),
                dropped: AtomicU64::new(0),
                bytes_in: AtomicU64::new(0),
                bytes_out: AtomicU64::new(0),
                keyframes: AtomicU64::new(0),
                total_encode_us: AtomicU64::new(0),
                last_encode_us: AtomicU64::new(0),
                max_encode_us: AtomicU64::new(0),
                restarts: AtomicU64::new(0),
                started: Instant::now(),
            }),
        }
    }

    pub fn record_input(&self, bytes: u64) {
        self.inner.frames_in.fetch_add(1, Ordering::Relaxed);
        self.inner.bytes_in.fetch_add(bytes, Ordering::Relaxed);
    }

    pub fn record_output(&self, bytes: u64, keyframe: bool, encode_us: u64) {
        let c = &self.inner;
        c.frames_out.fetch_add(1, Ordering::Relaxed);
        c.bytes_out.fetch_add(bytes, Ordering::Relaxed);
        if keyframe {
            c.keyframes.fetch_add(1, Ordering::Relaxed);
        }
        c.total_encode_us.fetch_add(encode_us, Ordering::Relaxed);
        c.last_encode_us.store(encode_us, Ordering::Relaxed);
        c.max_encode_us.fetch_max(encode_us, Ordering::Relaxed);
    }

    pub fn record_dropped(&self, count: u64) {
        self.inner.dropped.fetch_add(count, Ordering::Relaxed);
    }

    pub fn record_restart(&self) {
        self.inner.restarts.fetch_add(1, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> EncoderMetricsSnapshot {
        let c = &self.inner;
        EncoderMetricsSnapshot {
            frames_in: c.frames_in.load(Ordering::Relaxed),
            frames_out: c.frames_out.load(Ordering::Relaxed),
            frames_dropped: c.dropped.load(Ordering::Relaxed),
            bytes_in: c.bytes_in.load(Ordering::Relaxed),
            bytes_out: c.bytes_out.load(Ordering::Relaxed),
            keyframes: c.keyframes.load(Ordering::Relaxed),
            total_encode_us: c.total_encode_us.load(Ordering::Relaxed),
            last_encode_us: c.last_encode_us.load(Ordering::Relaxed),
            max_encode_us: c.max_encode_us.load(Ordering::Relaxed),
            restarts: c.restarts.load(Ordering::Relaxed),
            elapsed_us: c.started.elapsed().as_micros() as u64,
        }
    }
}

impl Default for EncoderMetrics {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_counters_accumulate() {
        let metrics = CaptureMetrics::new(30);
        metrics.record_frame(5_000, 0);
        metrics.record_frame(7_000, 33_000);
        metrics.record_frame(9_000, 66_000);
        metrics.record_dropped(2);
        let snap = metrics.snapshot();
        assert_eq!(snap.frames_captured, 3);
        assert_eq!(snap.frames_dropped, 2);
        assert_eq!(snap.average_capture_us(), 7_000);
        assert_eq!(snap.max_capture_us, 9_000);
        assert_eq!(snap.observed_span_us, 66_000);
        // 3 frames over 66 ms is about 45 fps.
        assert!((snap.effective_fps() - 45.45).abs() < 0.1);
        assert_eq!(snap.target_fps, 30);
    }

    #[test]
    fn empty_capture_metrics_do_not_divide_by_zero() {
        let snap = CaptureMetrics::new(60).snapshot();
        assert_eq!(snap.average_capture_us(), 0);
        assert_eq!(snap.effective_fps(), 0.0);
    }

    #[test]
    fn encoder_counters_track_ratio_and_bitrate() {
        let metrics = EncoderMetrics::new();
        metrics.record_input(1_000);
        metrics.record_input(1_000);
        metrics.record_output(100, true, 2_000);
        metrics.record_output(150, false, 3_000);
        metrics.record_dropped(1);
        metrics.record_restart();
        let snap = metrics.snapshot();
        assert_eq!(snap.frames_in, 2);
        assert_eq!(snap.frames_out, 2);
        assert_eq!(snap.keyframes, 1);
        assert_eq!(snap.frames_dropped, 1);
        assert_eq!(snap.restarts, 1);
        assert_eq!(snap.average_encode_us(), 2_500);
        assert_eq!(snap.compression_ratio(), 8.0);
        std::thread::sleep(std::time::Duration::from_millis(2));
        assert!(metrics.snapshot().elapsed_us >= 1_000);
        assert!(snap.effective_fps() >= 0.0);
        assert!(snap.bitrate_kbps() >= 0.0);
    }

    #[test]
    fn encoder_metrics_are_cloneable_and_shared() {
        let metrics = EncoderMetrics::new();
        let clone = metrics.clone();
        metrics.record_output(10, false, 1);
        assert_eq!(clone.snapshot().frames_out, 1);
    }
}
