//! End-to-end media pipeline tests against the real ffmpeg binary.
//!
//! These tests spawn ffmpeg, encode synthetic frames, decode the resulting
//! Annex-B stream and compare geometry and frame counts. They are the proof
//! that the pipeline is not mocked: every byte crosses a real pipe and a real
//! codec.

use er_core::error::ErrorCode;
use er_media::annexb::{nal_type, serialize_nals, split_annexb};
use er_media::audio::{
    AudioConfig, AudioDecoder, AudioEncoder, FfmpegAudioDecoder, FfmpegAudioEncoder,
};
use er_media::capture::{FrameSource, SyntheticSource};
use er_media::decode::{Decoder, FfmpegDecoder};
use er_media::encode::{Encoder, FfmpegEncoder, VideoCodec};
use er_media::frame::EncodedFrame;
use er_media::{CaptureConfig, DecoderConfig, EncoderConfig, ProbeReport};
use std::time::{Duration, Instant};

const WIDTH: u32 = 320;
const HEIGHT: u32 = 240;
const FPS: u32 = 30;
const FRAMES: usize = 30;

fn capture_config() -> CaptureConfig {
    CaptureConfig {
        width: WIDTH,
        height: HEIGHT,
        fps: FPS,
        ..Default::default()
    }
}

fn software_encoder_config() -> EncoderConfig {
    EncoderConfig {
        width: WIDTH,
        height: HEIGHT,
        fps: FPS,
        bitrate_kbps: 800,
        gop: 15,
        codec: VideoCodec::H264Libx264,
        preset: Some("ultrafast".to_string()),
        tune: Some("zerolatency".to_string()),
        ..Default::default()
    }
}

fn encode_frames(cfg: EncoderConfig, count: usize) -> (Vec<EncodedFrame>, SyntheticSource) {
    let mut source = SyntheticSource::new(capture_config()).expect("synthetic source");
    let mut encoder = FfmpegEncoder::new(cfg).expect("encoder starts");
    let mut encoded = Vec::new();
    for _ in 0..count {
        let frame = source.next_frame().expect("synthetic frame");
        encoded.extend(encoder.push_frame(&frame).expect("encode frame"));
    }
    encoded.extend(encoder.flush().expect("encoder flush"));
    (encoded, source)
}

fn decode_stream(chunks: &[EncodedFrame]) -> (Vec<er_media::DecodedFrame>, FfmpegDecoder) {
    let mut decoder = FfmpegDecoder::new(DecoderConfig::default()).expect("decoder starts");
    let mut frames = Vec::new();
    for chunk in chunks {
        frames.extend(decoder.push_data(&chunk.data).expect("decode push"));
    }
    frames.extend(decoder.flush().expect("decoder flush"));
    (frames, decoder)
}

#[test]
fn synthetic_30_frames_encode_decode_roundtrip() {
    let started = Instant::now();
    assert!(
        ProbeReport::cached().has_encoder("libx264"),
        "libx264 is required"
    );

    let (encoded, source) = encode_frames(software_encoder_config(), FRAMES);
    assert_eq!(source.produced(), FRAMES as u64);
    assert_eq!(encoded.len(), FRAMES, "one access unit per frame expected");
    assert!(
        encoded.iter().any(|frame| frame.keyframe),
        "no keyframe in the stream"
    );
    assert!(
        encoded[0].keyframe,
        "the first access unit must be a keyframe"
    );
    let mut last_pts = 0;
    for frame in &encoded {
        assert!(frame.pts_us >= last_pts, "pts went backwards");
        last_pts = frame.pts_us;
        assert!(frame.data.starts_with(&[0, 0, 0, 1]), "missing start code");
    }

    let (decoded, decoder) = decode_stream(&encoded);
    assert_eq!(decoder.dimensions(), Some((WIDTH, HEIGHT)));
    assert_eq!(decoded.len(), FRAMES, "decoded frame count differs");
    for frame in &decoded {
        assert_eq!((frame.width, frame.height), (WIDTH, HEIGHT));
        assert_eq!(frame.data.len(), (WIDTH * HEIGHT * 4) as usize);
    }
    let mut last_pts = 0;
    for frame in &decoded {
        assert!(frame.pts_us >= last_pts, "decoded pts went backwards");
        last_pts = frame.pts_us;
    }
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(30),
        "roundtrip took {elapsed:?}"
    );
}

/// The protocol contract a receiver depends on: every IDR must be decodeable on
/// its own, so SPS and PPS have to precede the IDR slice in the same access unit.
/// x264 can be told to repeat them, hardware encoders often do not; the encoder
/// wrapper caches the pair and rewrites the access unit either way.
#[test]
fn every_idr_carries_sps_and_pps() {
    let cfg = EncoderConfig {
        gop: 5,
        ..software_encoder_config()
    };
    let (encoded, _) = encode_frames(cfg, 16);
    let keyframes: Vec<&EncodedFrame> = encoded.iter().filter(|frame| frame.keyframe).collect();
    assert!(
        keyframes.len() >= 3,
        "only {} keyframes in 16 frames at gop=5",
        keyframes.len()
    );
    for (index, frame) in keyframes.iter().enumerate() {
        let types: Vec<u8> = split_annexb(&frame.data)
            .iter()
            .map(|nal| nal_type(nal))
            .collect();
        let sps = types.iter().position(|kind| *kind == 7);
        let pps = types.iter().position(|kind| *kind == 8);
        let idr = types
            .iter()
            .position(|kind| *kind == 5)
            .unwrap_or_else(|| panic!("keyframe #{index} has no IDR slice: {types:?}"));
        let sps = sps.unwrap_or_else(|| panic!("keyframe #{index} has no SPS: {types:?}"));
        let pps = pps.unwrap_or_else(|| panic!("keyframe #{index} has no PPS: {types:?}"));
        assert!(
            sps < idr && pps < idr,
            "keyframe #{index} must carry SPS/PPS before the IDR: {types:?}"
        );
    }
}

/// A controller that joins while the host is mid-GOP receives P-frames only.
/// The decoder must not feed ffmpeg without a keyframe, and it must recover the
/// moment a self-contained IDR arrives - that is what the host sends in answer
/// to a RequestKeyframe.
#[test]
fn decoder_joins_mid_gop_and_recovers_on_the_next_idr() {
    let cfg = EncoderConfig {
        gop: 5,
        ..software_encoder_config()
    };
    let (encoded, _) = encode_frames(cfg, 16);
    let second_key = encoded
        .iter()
        .enumerate()
        .find(|(index, frame)| *index > 0 && frame.keyframe)
        .map(|(index, _)| index)
        .expect("a second keyframe in the stream");
    assert!(second_key >= 2, "the stream needs a GOP before the join");

    let mut decoder = FfmpegDecoder::new(DecoderConfig::default()).expect("decoder");
    // Everything from just after the first IDR: no SPS/PPS, no reference frame.
    for chunk in &encoded[1..second_key] {
        let pictures = decoder.push_data(&chunk.data).expect("push");
        assert!(
            pictures.is_empty(),
            "a P-frame must not decode before a keyframe"
        );
    }
    assert!(decoder.awaiting_keyframe());
    assert_eq!(
        decoder.skipped_before_keyframe(),
        (second_key - 1) as u64,
        "every pre-keyframe picture is counted as dropped"
    );

    // The host answers the keyframe request: from here on the stream is fed to
    // ffmpeg again. flush() is the deterministic drain point - ffmpeg holds the
    // tail of a pipe-fed stream until EOF, so counting pictures before it would
    // measure the demuxer, not this decoder.
    let mut frames = decoder
        .push_data(&encoded[second_key].data)
        .expect("push idr");
    assert!(!decoder.awaiting_keyframe());
    for chunk in &encoded[second_key + 1..] {
        frames.extend(decoder.push_data(&chunk.data).expect("push after idr"));
    }
    frames.extend(decoder.flush().expect("flush"));
    assert!(
        !frames.is_empty(),
        "the injected IDR did not decode: recovery never happened"
    );
    assert_eq!((frames[0].width, frames[0].height), (WIDTH, HEIGHT));
    assert!(
        frames.len() >= encoded.len() - second_key - 1,
        "decoded {} pictures, expected at least {}",
        frames.len(),
        encoded.len() - second_key - 1
    );
}

/// A keyframe whose SPS/PPS were lost must still decode: the decoder caches the
/// pair and replays it in front of the keyframe before ffmpeg sees it.
#[test]
fn decoder_replays_cached_parameter_sets_for_a_keyframe_that_lost_them() {
    let cfg = EncoderConfig {
        gop: 4,
        ..software_encoder_config()
    };
    let (encoded, _) = encode_frames(cfg, 9);
    let second_key = encoded
        .iter()
        .enumerate()
        .find(|(index, frame)| *index > 0 && frame.keyframe)
        .map(|(index, _)| index)
        .expect("second keyframe");

    let mut decoder = FfmpegDecoder::new(DecoderConfig::default()).expect("decoder");
    for chunk in &encoded[..second_key] {
        decoder.push_data(&chunk.data).expect("push");
    }

    // Strip SPS/PPS from the keyframe, as a lossy hop or a non-repeating encoder
    // would leave it.
    let nals: Vec<Vec<u8>> = split_annexb(&encoded[second_key].data)
        .into_iter()
        .filter(|nal| !matches!(nal_type(nal), 7 | 8))
        .collect();
    let stripped = serialize_nals(&nals);
    assert!(!nals.iter().any(|nal| matches!(nal_type(nal), 7 | 8)));

    let mut frames = decoder.push_data(&stripped).expect("push stripped idr");
    for chunk in &encoded[second_key + 1..] {
        frames.extend(decoder.push_data(&chunk.data).expect("push"));
    }
    frames.extend(decoder.flush().expect("flush"));
    assert!(
        !frames.is_empty(),
        "the cached SPS/PPS were not replayed in front of the keyframe"
    );
    assert_eq!((frames[0].width, frames[0].height), (WIDTH, HEIGHT));
}

#[test]
fn hardware_encoder_runs_when_the_probe_lists_it() {
    let report = ProbeReport::cached();
    if !report.has_encoder("h264_videotoolbox") {
        eprintln!("h264_videotoolbox is not available, skipping");
        return;
    }
    let cfg = EncoderConfig {
        width: 160,
        height: 120,
        fps: 15,
        bitrate_kbps: 400,
        gop: 10,
        codec: VideoCodec::H264VideoToolbox,
        ..Default::default()
    };
    let mut source = SyntheticSource::new(CaptureConfig {
        width: 160,
        height: 120,
        fps: 15,
        ..Default::default()
    })
    .unwrap();
    let mut encoder = FfmpegEncoder::new(cfg).expect("videotoolbox encoder");
    let mut units = Vec::new();
    for _ in 0..10 {
        let frame = source.next_frame().unwrap();
        units.extend(encoder.push_frame(&frame).expect("encode"));
    }
    units.extend(encoder.flush().expect("flush"));
    assert!(!units.is_empty(), "videotoolbox produced no output");
    assert!(units.iter().any(|unit| unit.keyframe));
}

#[test]
fn bitrate_change_restarts_the_encoder_and_keeps_frames() {
    let mut source = SyntheticSource::new(capture_config()).unwrap();
    let mut encoder = FfmpegEncoder::new(software_encoder_config()).expect("encoder");
    let mut all = Vec::new();
    for _ in 0..5 {
        let frame = source.next_frame().unwrap();
        all.extend(encoder.push_frame(&frame).unwrap());
    }
    all.extend(encoder.set_bitrate(1_600).expect("bitrate change"));
    assert_eq!(encoder.config().bitrate_kbps, 1_600);
    for _ in 0..5 {
        let frame = source.next_frame().unwrap();
        all.extend(encoder.push_frame(&frame).unwrap());
    }
    all.extend(encoder.flush().unwrap());
    let metrics = encoder.metrics();
    assert_eq!(metrics.restarts, 1);
    assert!(!all.is_empty());
    assert_eq!(metrics.frames_in, 10);
    // A rate change must not throw away pictures: 10 in, 10 (or more) out.
    assert!(
        metrics.frames_out >= 10,
        "frames_out={}",
        metrics.frames_out
    );
}

#[test]
fn decoder_recovers_after_corrupt_input() {
    let (encoded, _) = encode_frames(software_encoder_config(), 6);
    assert!(encoded.len() >= 4);
    let mut decoder = FfmpegDecoder::new(DecoderConfig::default()).expect("decoder");

    // Decode the first two access units, then feed garbage.
    let mut frames = Vec::new();
    for chunk in &encoded[..2] {
        frames.extend(decoder.push_data(&chunk.data).unwrap());
    }
    let garbage_result = decoder.push_data(&[0x00, 0x00, 0x01, 0x65, 0xff, 0xff]);
    let flush_result = decoder.flush();
    let failed = garbage_result.is_err() || flush_result.is_err();
    if let Ok(rest) = flush_result {
        frames.extend(rest);
    }

    // Recovery: reset respawns ffmpeg and the stream can be decoded again.
    decoder.reset().expect("decoder reset");
    assert!(decoder.dimensions().is_none());
    let mut recovered = Vec::new();
    for chunk in &encoded {
        recovered.extend(decoder.push_data(&chunk.data).expect("decode after reset"));
    }
    recovered.extend(decoder.flush().expect("flush after reset"));
    assert!(
        !recovered.is_empty(),
        "decoder produced nothing after reset"
    );
    assert!(
        recovered.len() <= encoded.len(),
        "decoder invented frames after reset: {} > {}",
        recovered.len(),
        encoded.len()
    );
    let _ = failed;
}

#[test]
fn encoder_rejects_an_unknown_codec_name() {
    let cfg = EncoderConfig {
        codec: VideoCodec::Other("definitely_not_a_codec".to_string()),
        ..software_encoder_config()
    };
    let err = FfmpegEncoder::new(cfg).unwrap_err();
    assert_eq!(err.code, ErrorCode::MediaEncoderUnavailable);
    assert!(
        err.message.contains("definitely_not_a_codec"),
        "{}",
        err.message
    );
}

#[test]
fn encoder_rejects_frames_of_the_wrong_geometry() {
    let mut encoder = FfmpegEncoder::new(software_encoder_config()).expect("encoder");
    let frame = er_media::VideoFrame::bgra(160, 120, vec![0u8; 160 * 120 * 4], 0, 0).unwrap();
    let err = encoder.push_frame(&frame).unwrap_err();
    assert_eq!(err.code, ErrorCode::MediaUnsupportedFormat);
}

#[test]
fn pushing_after_flush_is_an_error() {
    let mut source = SyntheticSource::new(capture_config()).unwrap();
    let mut encoder = FfmpegEncoder::new(software_encoder_config()).unwrap();
    let frame = source.next_frame().unwrap();
    let _ = encoder.push_frame(&frame).unwrap();
    let _ = encoder.flush().unwrap();
    let err = encoder.push_frame(&frame).unwrap_err();
    assert_eq!(err.code, ErrorCode::MediaEncoderFailed);
}

fn tone(sample_rate: u32, channels: u16, seconds: f32) -> Vec<u8> {
    let frames = (sample_rate as f32 * seconds) as usize;
    let mut data = Vec::with_capacity(frames * channels as usize * 2);
    for index in 0..frames {
        let t = index as f32 / sample_rate as f32;
        let value = (t * 440.0 * std::f32::consts::TAU).sin();
        let sample = (value * 8_000.0) as i16;
        for _ in 0..channels {
            data.extend_from_slice(&sample.to_le_bytes());
        }
    }
    data
}

#[test]
fn aac_audio_roundtrip() {
    let cfg = AudioConfig::default();
    let mut encoder = FfmpegAudioEncoder::new(cfg.clone()).expect("audio encoder");
    let pcm = tone(cfg.sample_rate, cfg.channels, 0.2);
    let frame = er_media::AudioFrame::new(cfg.sample_rate, cfg.channels, pcm, 0).unwrap();
    let mut units = encoder.push_frame(&frame).expect("encode audio");
    units.extend(encoder.flush().expect("audio flush"));
    assert!(!units.is_empty(), "AAC encoder produced no frames");
    let mut last_pts = 0;
    for unit in &units {
        assert!(unit.pts_us >= last_pts);
        last_pts = unit.pts_us;
    }

    let mut decoder = FfmpegAudioDecoder::new(cfg.clone()).expect("audio decoder");
    let mut decoded = Vec::new();
    for unit in &units {
        decoded.extend(decoder.push_data(&unit.data).expect("decode audio"));
    }
    decoded.extend(decoder.flush().expect("audio decoder flush"));
    let samples: usize = decoded.iter().map(|frame| frame.samples()).sum();
    // AAC adds encoder delay; allow a small margin around 0.2 s.
    assert!(samples > 8_000, "decoded only {samples} samples");
    assert!(samples < 12_500, "decoded too many samples: {samples}");
    for frame in &decoded {
        assert_eq!(frame.sample_rate, cfg.sample_rate);
        assert_eq!(frame.channels, cfg.channels);
    }
}

#[test]
fn opus_audio_roundtrip_when_libopus_is_available() {
    if !er_media::audio::AudioCodec::Opus.is_available() {
        eprintln!("libopus is not available, skipping");
        return;
    }
    let cfg = AudioConfig {
        codec: er_media::audio::AudioCodec::Opus,
        ..Default::default()
    };
    let mut encoder = FfmpegAudioEncoder::new(cfg.clone()).expect("opus encoder");
    let pcm = tone(cfg.sample_rate, cfg.channels, 0.2);
    let frame = er_media::AudioFrame::new(cfg.sample_rate, cfg.channels, pcm, 0).unwrap();
    let mut units = encoder.push_frame(&frame).expect("encode opus");
    units.extend(encoder.flush().expect("opus flush"));
    assert!(!units.is_empty());
    let mut decoder = FfmpegAudioDecoder::new(cfg.clone()).expect("opus decoder");
    let mut decoded = Vec::new();
    for unit in &units {
        decoded.extend(decoder.push_data(&unit.data).expect("decode opus"));
    }
    decoded.extend(decoder.flush().expect("opus decoder flush"));
    let samples: usize = decoded.iter().map(|frame| frame.samples()).sum();
    assert!(samples > 4_000, "opus decoded {samples} samples");
}

#[test]
fn decoder_rejects_an_empty_push_and_serves_frames_after_flush() {
    let (encoded, _) = encode_frames(software_encoder_config(), 3);
    let mut decoder = FfmpegDecoder::new(DecoderConfig::default()).unwrap();
    assert!(decoder.push_data(&[]).unwrap().is_empty());
    let mut frames = Vec::new();
    for chunk in &encoded {
        frames.extend(decoder.push_data(&chunk.data).unwrap());
    }
    frames.extend(decoder.flush().unwrap());
    assert_eq!(frames.len(), 3);
    assert!(decoder.push_data(&encoded[0].data).is_err());
}
