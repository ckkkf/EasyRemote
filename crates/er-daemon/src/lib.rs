//! Media loops that turn a peer session into a working remote desktop.
//!
//! The media crate is synchronous (ffmpeg drives child processes), so every
//! loop here is explicitly blocking and must run on a dedicated thread. Async
//! callers wrap them in tokio::task::spawn_blocking; the session channels are
//! used with blocking_send/blocking_recv so the boundary stays explicit.
//!
//! Scope of this crate: the vertical slice host-capture -> encode -> session ->
//! decode. Control-plane wiring (device registration, approvals, candidate
//! exchange) lives in the agent's control client and is composed by the
//! binaries in a later step.

pub mod duplex;
pub mod network;
pub mod node;
pub mod web_host;

use er_agent::session::{SessionEvent, SessionHandle};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_media::capture::FrameSource;
use er_media::decode::{DecodedFrame, Decoder};
use er_media::encode::Encoder;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HostMediaStats {
    pub frames_captured: u64,
    pub frames_sent: u64,
    pub bytes_sent: u64,
    pub keyframes: u64,
    /// Keyframe requests from the peer that this loop satisfied.
    pub keyframe_requests: u64,
    pub avg_encode_ms: f32,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ControllerMediaStats {
    pub frames_received: u64,
    pub bytes_received: u64,
    pub frames_decoded: u64,
    pub keyframes: u64,
    pub avg_decode_ms: f32,
    pub avg_frame_gap_ms: f32,
    pub width: u32,
    pub height: u32,
}

/// Host side: capture, encode and push access units into the session.
///
/// Stops after max_frames (when set) or when the session closes. Returns the
/// measured counters so the caller can report real numbers instead of guesses.
pub fn run_host_media(
    session: &SessionHandle,
    source: &mut dyn FrameSource,
    encoder: &mut dyn Encoder,
    max_frames: Option<u64>,
) -> Result<HostMediaStats> {
    // Never asked to stop: the session itself is the only stop condition.
    let stop = AtomicBool::new(false);
    run_host_media_to(&session.video_out, source, encoder, max_frames, &stop, None)
}

/// Same as [`run_host_media`] but takes the video channel directly and polls a
/// stop flag, so a daemon can tear the media thread down when the session ends
/// instead of waiting for the peer to disappear.
/// `keyframe_requests` is set by the session event loop when the peer sends a
/// `RequestKeyframe`; the loop consumes it and forces the encoder to emit a
/// self-contained IDR. `None` means this caller has no peer to ask.
pub fn run_host_media_to(
    video_out: &tokio::sync::mpsc::Sender<(Vec<u8>, bool)>,
    source: &mut dyn FrameSource,
    encoder: &mut dyn Encoder,
    max_frames: Option<u64>,
    stop: &AtomicBool,
    keyframe_requests: Option<&AtomicBool>,
) -> Result<HostMediaStats> {
    let started = Instant::now();
    let mut stats = HostMediaStats::default();
    let mut encode_total = Duration::ZERO;
    // Pace the source to its advertised rate. A real capture already blocks for
    // a frame interval; a synthetic source produces as fast as it can and would
    // flood the encoder and the peer. Sleeping only when we are *ahead* of the
    // schedule keeps the reported fps honest without slowing real capture.
    let frame_interval = Duration::from_micros(1_000_000 / source.info().fps.max(1) as u64);
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if keyframe_requests
            .map(|flag| flag.swap(false, Ordering::SeqCst))
            .unwrap_or(false)
        {
            // A controller joined or its decoder was reset: a P-frame is useless
            // to it until a self-contained IDR arrives.
            let forced = encoder.force_keyframe()?;
            stats.keyframe_requests += 1;
            for unit in forced {
                if video_out
                    .blocking_send((unit.data.clone(), unit.keyframe))
                    .is_err()
                {
                    return Err(EasyRemoteError::new(
                        ErrorCode::SessionExpired,
                        "session closed while sending video",
                    ));
                }
                stats.frames_sent += 1;
                stats.bytes_sent += unit.data.len() as u64;
                if unit.keyframe {
                    stats.keyframes += 1;
                }
            }
        }
        if stats.frames_captured > 0 {
            let due = started + frame_interval.saturating_mul(stats.frames_captured as u32);
            if let Some(wait) = due.checked_duration_since(Instant::now()) {
                if wait > Duration::from_millis(1) {
                    std::thread::sleep(wait);
                }
            }
        }
        if let Some(limit) = max_frames {
            if stats.frames_captured >= limit {
                break;
            }
        }
        let frame = source
            .next_frame()
            .map_err(|e| EasyRemoteError::new(ErrorCode::MediaCaptureUnavailable, e.to_string()))?;
        stats.frames_captured += 1;
        let t0 = Instant::now();
        let units = encoder.push_frame(&frame)?;
        encode_total += t0.elapsed();
        for unit in units {
            if video_out
                .blocking_send((unit.data.clone(), unit.keyframe))
                .is_err()
            {
                return Err(EasyRemoteError::new(
                    ErrorCode::SessionExpired,
                    "session closed while sending video",
                ));
            }
            stats.frames_sent += 1;
            stats.bytes_sent += unit.data.len() as u64;
            if unit.keyframe {
                stats.keyframes += 1;
            }
        }
    }
    for unit in encoder.flush()? {
        if video_out
            .blocking_send((unit.data.clone(), unit.keyframe))
            .is_ok()
        {
            stats.frames_sent += 1;
            stats.bytes_sent += unit.data.len() as u64;
            if unit.keyframe {
                stats.keyframes += 1;
            }
        }
    }
    stats.elapsed_ms = started.elapsed().as_millis() as u64;
    if stats.frames_sent > 0 {
        stats.avg_encode_ms =
            (encode_total.as_secs_f64() * 1000.0 / stats.frames_captured.max(1) as f64) as f32;
    }
    Ok(stats)
}

/// Controller side: pull video events, feed the decoder and measure the path.
///
/// Stops after max_frames decoded, after the idle timeout, or when the session
/// closes.
pub fn run_controller_media(
    session: &mut SessionHandle,
    decoder: &mut dyn Decoder,
    max_frames: u64,
    idle_timeout: Duration,
) -> Result<ControllerMediaStats> {
    let mut stats = ControllerMediaStats::default();
    let mut decode_total = Duration::ZERO;
    let mut last_arrival: Option<Instant> = None;
    // Poll with a bounded wait: blocking_recv has no timeout, and a stalled peer
    // must not pin the daemon thread forever.
    let deadline = Instant::now() + idle_timeout;
    while stats.frames_decoded < max_frames && Instant::now() < deadline {
        let event = match session.events.try_recv() {
            Ok(event) => event,
            Err(tokio::sync::mpsc::error::TryRecvError::Empty) => {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            }
            Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => break,
        };
        match event {
            SessionEvent::Video(frame) => {
                stats.frames_received += 1;
                stats.bytes_received += frame.data.len() as u64;
                if frame.keyframe {
                    stats.keyframes += 1;
                }
                if let Some(previous) = last_arrival {
                    let gap = previous.elapsed().as_secs_f32() * 1000.0;
                    stats.avg_frame_gap_ms = if stats.frames_received <= 2 {
                        gap
                    } else {
                        stats.avg_frame_gap_ms * 0.8 + gap * 0.2
                    };
                }
                last_arrival = Some(Instant::now());
                let t0 = Instant::now();
                let mut decoded_frames: Vec<DecodedFrame> = decoder.push_data(&frame.data)?;
                // The decoder buffers: pictures become available through
                // next_frame as the child process emits them.
                while let Some(picture) = decoder.next_frame(Duration::from_millis(2))? {
                    decoded_frames.push(picture);
                }
                decode_total += t0.elapsed();
                if let Some(last) = decoded_frames.last() {
                    stats.width = last.width;
                    stats.height = last.height;
                }
                stats.frames_decoded += decoded_frames.len() as u64;
            }
            SessionEvent::Closed(_) => break,
            _ => {}
        }
    }
    for picture in decoder.flush()? {
        stats.width = picture.width;
        stats.height = picture.height;
        stats.frames_decoded += 1;
    }
    if stats.frames_decoded > 0 {
        stats.avg_decode_ms =
            (decode_total.as_secs_f64() * 1000.0 / stats.frames_decoded as f64) as f32;
    }
    Ok(stats)
}
