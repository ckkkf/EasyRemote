//! Real macOS screen-capture verification.
//!
//! This integration test is deliberately `#[ignore]`d: it needs the Screen
//! Recording permission and a real desktop, so CI must not run it.
//! `scripts/verify_real_capture.sh` checks the permission, runs this test with
//! `--ignored`, and the observed numbers are recorded in
//! `docs/architecture/known-gaps.md`.
//!
//! The assertions are content-based on purpose. "Frames arrived" alone is not
//! proof of a real capture: a permission-denied or blank capture can still emit
//! solid-color frames. A solid frame has byte entropy near zero and a dominant
//! color ratio near 1.0, so both are measured and bounded below/above.

#[cfg(target_os = "macos")]
mod macos {
    use er_media::capture::macos_ffmpeg::MacFfmpegCapture;
    use er_media::capture::FrameSource;
    use er_media::frame::VideoFrame;
    use er_media::{CaptureConfig, PixelFormat};
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    const SECONDS: u64 = 3;
    const FPS: u32 = 15;
    const WIDTH: u32 = 640;
    const HEIGHT: u32 = 360;

    #[derive(Debug, Clone, Copy)]
    struct FrameStats {
        /// Shannon entropy of the sampled byte values, bits per byte.
        entropy: f64,
        /// Share of the most frequent sampled pixel color.
        dominant_ratio: f64,
        /// Number of distinct sampled pixel colors.
        colors: usize,
    }

    fn analyze(frame: &VideoFrame) -> FrameStats {
        // Sampling keeps this cheap for large frames while still covering the
        // whole picture evenly.
        let byte_step = (frame.data.len() / 200_000).max(1);
        let mut histogram = [0u64; 256];
        let mut samples = 0u64;
        for byte in frame.data.iter().step_by(byte_step) {
            histogram[*byte as usize] += 1;
            samples += 1;
        }
        let entropy = if samples == 0 {
            0.0
        } else {
            histogram
                .iter()
                .filter(|count| **count > 0)
                .map(|count| {
                    let p = *count as f64 / samples as f64;
                    -p * p.log2()
                })
                .sum()
        };

        // Pixels are BGRA (or RGBA). The channel order does not matter for a
        // distinct-color/dominant-color test, only that all three channels are
        // used consistently.
        let pixel_count = frame.data.len() / 4;
        let pixel_step = (pixel_count / 100_000).max(1);
        let mut colors: HashMap<(u8, u8, u8), u64> = HashMap::new();
        let mut pixel_samples = 0u64;
        for index in (0..pixel_count).step_by(pixel_step) {
            let offset = index * 4;
            let key = (
                frame.data[offset],
                frame.data[offset + 1],
                frame.data[offset + 2],
            );
            *colors.entry(key).or_insert(0) += 1;
            pixel_samples += 1;
        }
        let dominant = colors.values().copied().max().unwrap_or(0);
        FrameStats {
            entropy,
            dominant_ratio: if pixel_samples == 0 {
                1.0
            } else {
                dominant as f64 / pixel_samples as f64
            },
            colors: colors.len(),
        }
    }

    #[test]
    #[ignore = "needs the macOS Screen Recording permission and a real desktop; run scripts/verify_real_capture.sh"]
    fn real_capture_three_seconds_has_content() {
        let config = CaptureConfig {
            display_index: 0,
            fps: FPS,
            width: WIDTH,
            height: HEIGHT,
            format: PixelFormat::Bgra,
            capture_cursor: true,
            device_index: None,
        };
        let mut source = match MacFfmpegCapture::open(config) {
            Ok(source) => source,
            Err(err) => panic!(
                "real capture could not start: code={} message={} detail={:?}",
                err.code.token(),
                err.message,
                err.detail
            ),
        };
        let info = source.info();
        assert!(!info.synthetic, "the capture source must not be synthetic");
        assert_eq!(info.backend, "ffmpeg-avfoundation");

        let started = Instant::now();
        let deadline = started + Duration::from_secs(SECONDS);
        let mut frames = 0u64;
        let mut min_entropy = f64::INFINITY;
        let mut max_entropy = 0.0f64;
        let mut entropy_sum = 0.0f64;
        let mut min_colors = usize::MAX;
        let mut max_dominant = 0.0f64;
        let mut total_bytes = 0u64;

        while Instant::now() < deadline {
            let frame = match source.next_frame() {
                Ok(frame) => frame,
                Err(err) => panic!(
                    "capture stopped after {frames} frames: code={} message={} detail={:?}",
                    err.code.token(),
                    err.message,
                    err.detail
                ),
            };
            assert_eq!((frame.width, frame.height), (WIDTH, HEIGHT));
            total_bytes += frame.data.len() as u64;
            let stats = analyze(&frame);
            frames += 1;
            entropy_sum += stats.entropy;
            min_entropy = min_entropy.min(stats.entropy);
            max_entropy = max_entropy.max(stats.entropy);
            min_colors = min_colors.min(stats.colors);
            max_dominant = max_dominant.max(stats.dominant_ratio);
        }
        let elapsed = started.elapsed();
        let mean_entropy = if frames == 0 {
            0.0
        } else {
            entropy_sum / frames as f64
        };
        source.close().expect("capture closes cleanly");

        println!(
            "real-capture: backend={} synthetic={} size={}x{} fps={} seconds={} frames={} elapsed_ms={} bytes={} entropy_bits_per_byte(min/mean/max)={:.4}/{:.4}/{:.4} min_distinct_colors={} max_dominant_ratio={:.4}",
            info.backend,
            info.synthetic,
            info.width,
            info.height,
            info.fps,
            SECONDS,
            frames,
            elapsed.as_millis(),
            total_bytes,
            min_entropy,
            mean_entropy,
            max_entropy,
            min_colors,
            max_dominant
        );

        // A working 15 fps capture for 3 s should deliver at least half of the
        // nominal frames (startup and scheduling jitter are expected).
        let minimum_frames = u64::from(FPS * SECONDS as u32) / 2;
        assert!(
            frames >= minimum_frames,
            "only {frames} frames in {SECONDS}s; expected at least {minimum_frames}"
        );
        // A real desktop is not a flat color: a solid frame sits near 0 bits.
        assert!(
            mean_entropy >= 2.0,
            "mean byte entropy {mean_entropy:.4} bits/byte is too low for a real desktop; the capture is probably blank"
        );
        assert!(
            max_dominant < 0.98,
            "one color covers {max_dominant:.4} of a frame; the capture looks like a solid color"
        );
        assert!(
            min_colors >= 64,
            "the emptiest frame has only {min_colors} distinct sampled colors"
        );
    }
}

#[cfg(not(target_os = "macos"))]
#[test]
#[ignore = "real screen capture is only implemented for macOS in er-media"]
fn real_capture_requires_macos() {
    panic!("this test is only meaningful on macOS");
}
