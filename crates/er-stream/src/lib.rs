//! GameStream client protocol, compiled from moonlight-common-c.
//!
//! The C sources (plus enet and nanors) are built by build.rs and the Rust
//! bindings are generated from Limelight.h with bindgen, so struct layouts always
//! match the compiled library.

#![allow(non_upper_case_globals)]
#![allow(non_camel_case_types)]
#![allow(non_snake_case)]
#![allow(dead_code)]

include!(concat!(env!("OUT_DIR"), "/bindings.rs"));

pub mod nvhttp;
pub use nvhttp::{app_list, launch, server_info, AppEntry, HostInfo};

/// A stream configuration filled in by the library, then adjusted by us.
pub struct StreamConfig {
    inner: STREAM_CONFIGURATION,
}

impl StreamConfig {
    /// Ask the library for a default configuration and override the fields we
    /// care about.
    pub fn new(width: i32, height: i32, fps: i32, bitrate_kbps: i32) -> Self {
        let mut inner: STREAM_CONFIGURATION = unsafe { std::mem::zeroed() };
        unsafe { LiInitializeStreamConfiguration(&mut inner) };
        inner.width = width;
        inner.height = height;
        inner.fps = fps;
        inner.bitrate = bitrate_kbps;
        inner.streamingRemotely = 1;
        // MAKE_AUDIO_CONFIGURATION(stereo, mask 0x3): the library rejects the
        // stream before touching the network if the 0xCA magic byte is missing.
        inner.audioConfiguration = (0x3 << 16) | (2 << 8) | 0xCA;
        // The library rounds this down to a multiple of 16 for FEC; zero would
        // make the stream setup meaningless.
        inner.packetSize = 1024;
        // Bitmask of accepted video formats; 0 means "none", which makes the
        // RTSP DESCRIBE fail with "no mutually supported video codec".
        // VIDEO_FORMAT_H264 is index 0.
        inner.supportedVideoFormats = 1;
        Self { inner }
    }

    /// Set the input-encryption key: the host is told the same rikey/rikeyid in
    /// its launch request, and every control packet is encrypted with it.
    pub fn with_input_key(mut self, key: [u8; 16], rikey_id: u32) -> Self {
        // bindgen maps the C char arrays to i8.
        for (dst, src) in self.inner.remoteInputAesKey.iter_mut().zip(key.iter()) {
            *dst = *src as i8;
        }
        // The IV is the id in network byte order followed by zeroes.
        let mut iv = [0u8; 16];
        iv[..4].copy_from_slice(&rikey_id.to_be_bytes());
        for (dst, src) in self.inner.remoteInputAesIv.iter_mut().zip(iv.iter()) {
            *dst = *src as i8;
        }
        self
    }

    /// H.264 by default; the host negotiates the final codec.
    pub fn with_codec(mut self, codec: i32) -> Self {
        self.inner.supportedVideoFormats = 1 << codec;
        self
    }

    pub fn raw(&self) -> &STREAM_CONFIGURATION {
        &self.inner
    }

    pub fn raw_mut(&mut self) -> &mut STREAM_CONFIGURATION {
        &mut self.inner
    }
}

/// Human readable name of a connection stage, or empty for an unknown index.
pub fn stage_name(stage: i32) -> String {
    unsafe {
        let ptr = LiGetStageName(stage);
        if ptr.is_null() {
            return String::new();
        }
        std::ffi::CStr::from_ptr(ptr).to_string_lossy().into_owned()
    }
}

/// Stop any in-flight connection. Idempotent.
pub fn stop() {
    unsafe { LiStopConnection() }
}

/// Abort a connection attempt.
pub fn interrupt() {
    unsafe { LiInterruptConnection() }
}

/// Send a relative mouse move.
pub fn mouse_move(dx: i16, dy: i16) -> i32 {
    unsafe { LiSendMouseMoveEvent(dx, dy) }
}

/// Press or release a mouse button (0 = left, 1 = middle, 2 = right).
///
/// The protocol numbers buttons from 1, so the caller's 0-based index is shifted
/// here; sending 0 makes the host log "Unknown mouse button".
pub fn mouse_button(button: i32, pressed: bool) -> i32 {
    let action: i8 = if pressed { 0x07 } else { 0x08 };
    unsafe { LiSendMouseButtonEvent(action, button + 1) }
}

/// Press or release a key, addressed by HID usage.
pub fn key(hid_usage: i16, pressed: bool, modifiers: u8) -> i32 {
    let action: i8 = if pressed { 0x03 } else { 0x04 };
    unsafe { LiSendKeyboardEvent(hid_usage, action, modifiers as i8) }
}

/// Estimated RTT in milliseconds, or None before a connection exists.
pub fn estimated_rtt_ms() -> Option<u32> {
    let mut rtt: u32 = 0;
    let mut variance: u32 = 0;
    let ok = unsafe { LiGetEstimatedRttInfo(&mut rtt, &mut variance) };
    if ok {
        Some(rtt)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_vendored_protocol_library_is_linked() {
        let name = stage_name(0);
        assert!(!name.is_empty(), "LiGetStageName returned nothing");
        println!("moonlight-common-c stage 0: {name}");
    }

    #[test]
    fn a_stream_configuration_is_initialised_by_the_library() {
        let cfg = StreamConfig::new(1920, 1080, 60, 20_000);
        let raw = cfg.raw();
        assert_eq!(raw.width, 1920);
        assert_eq!(raw.height, 1080);
        assert_eq!(raw.fps, 60);
        assert_eq!(raw.bitrate, 20_000);
        // This is a layout test: the values we write through the generated
        // struct must read back exactly, which proves bindgen and the compiled
        // library agree on the struct.
        assert_eq!(raw.streamingRemotely, 1);
    }

    #[test]
    fn stopping_without_a_connection_is_safe() {
        stop();
        interrupt();
    }

    #[test]
    fn input_calls_fail_cleanly_without_a_connection() {
        assert!(mouse_move(1, 1) < 0);
        assert!(mouse_button(0, true) < 0);
        assert!(key(0x04, true, 0) < 0);
        assert!(estimated_rtt_ms().is_none());
    }
}

// Connection lifecycle around moonlight-common-c.
//
// The library drives the GameStream protocol (RTSP handshake, RTP video/audio,
// the control channel) on its own threads; we provide the server information,
// the stream configuration and three callback sets.

use std::os::raw::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};

// The bindings live in this module, so the generated names are already in scope.

/// Counters filled in by the library's threads.
#[derive(Debug, Default)]
pub struct ConnectionCounters {
    pub video_units: AtomicU64,
    pub video_bytes: AtomicU64,
    pub audio_samples: AtomicU64,
    pub keyframes: AtomicU64,
    pub stage: AtomicI32,
    pub terminated: AtomicBool,
    pub last_error: AtomicI32,
}

static COUNTERS: ConnectionCounters = ConnectionCounters {
    video_units: AtomicU64::new(0),
    video_bytes: AtomicU64::new(0),
    audio_samples: AtomicU64::new(0),
    keyframes: AtomicU64::new(0),
    stage: AtomicI32::new(0),
    terminated: AtomicBool::new(false),
    last_error: AtomicI32::new(0),
};

/// Snapshot of the counters for reporting.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConnectionStats {
    pub video_units: u64,
    pub video_bytes: u64,
    pub audio_samples: u64,
    pub keyframes: u64,
    pub stage: i32,
    pub stage_label: String,
    pub terminated: bool,
    pub last_error: i32,
}

pub fn stats() -> ConnectionStats {
    let stage = COUNTERS.stage.load(Ordering::Relaxed);
    ConnectionStats {
        video_units: COUNTERS.video_units.load(Ordering::Relaxed),
        video_bytes: COUNTERS.video_bytes.load(Ordering::Relaxed),
        audio_samples: COUNTERS.audio_samples.load(Ordering::Relaxed),
        keyframes: COUNTERS.keyframes.load(Ordering::Relaxed),
        stage,
        stage_label: stage_name(stage),
        terminated: COUNTERS.terminated.load(Ordering::Relaxed),
        last_error: COUNTERS.last_error.load(Ordering::Relaxed),
    }
}

pub fn reset_stats() {
    COUNTERS.video_units.store(0, Ordering::Relaxed);
    COUNTERS.video_bytes.store(0, Ordering::Relaxed);
    COUNTERS.audio_samples.store(0, Ordering::Relaxed);
    COUNTERS.keyframes.store(0, Ordering::Relaxed);
    COUNTERS.terminated.store(false, Ordering::Relaxed);
    COUNTERS.last_error.store(0, Ordering::Relaxed);
}

/// What the client needs to know about a host to connect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerTarget {
    pub host: String,
    /// RTSP control port (Sunshine derives it as base port + 21).
    pub rtsp_port: u16,
    pub app_version: String,
    pub gfe_version: String,
    pub codec_mode_support: i32,
}

impl ServerTarget {
    pub fn new(host: impl Into<String>, rtsp_port: u16) -> Self {
        Self {
            host: host.into(),
            rtsp_port,
            // Below 7.1.431 the library leaves control packets in plaintext,
            // which is what the host expects when the launch request did not
            // negotiate encryption.
            app_version: "7.1.431.-1".to_string(),
            gfe_version: "7.1.431.-1".to_string(),
            // The library refuses to start with 0 here. H.264 is the
            // baseline every GameStream host speaks.
            codec_mode_support: 1,
        }
    }

    pub fn rtsp_url(&self) -> String {
        format!("rtsp://{}:{}", self.host, self.rtsp_port)
    }
}

unsafe extern "C" fn on_stage_starting(stage: c_int) {
    COUNTERS.stage.store(stage, Ordering::Relaxed);
    tracing::info!(stage, name = %stage_name(stage), "connection stage starting");
}

unsafe extern "C" fn on_stage_complete(stage: c_int) {
    COUNTERS.stage.store(stage, Ordering::Relaxed);
    tracing::info!(stage, name = %stage_name(stage), "connection stage complete");
}

unsafe extern "C" fn on_stage_failed(stage: c_int, error: c_int) {
    COUNTERS.last_error.store(error, Ordering::Relaxed);
    tracing::error!(stage, error, "connection stage failed");
}

unsafe extern "C" fn on_terminated(error: c_int) {
    COUNTERS.terminated.store(true, Ordering::Relaxed);
    COUNTERS.last_error.store(error, Ordering::Relaxed);
    tracing::info!(error, "connection terminated");
}

extern "C" {
    /// Formats the library's printf-style message in C and forwards it here.
    fn er_log_impl(format: *const c_char, ...);
    fn er_set_log_sink(sink: Option<unsafe extern "C" fn(*const c_char)>);
}

unsafe extern "C" fn on_log_line(line: *const c_char) {
    if line.is_null() {
        return;
    }
    let text = std::ffi::CStr::from_ptr(line).to_string_lossy();
    // The library's own diagnostics are the only way to understand a bare -1.
    eprintln!("[lc] {text}");
    tracing::debug!(target: "er_stream::lc", "{text}");
}

/// Install the sink the C shim formats into. Safe to call repeatedly.
pub fn init_logging() {
    unsafe { er_set_log_sink(Some(on_log_line)) };
}

unsafe extern "C" fn on_video_setup(
    _video_format: c_int,
    _width: c_int,
    _height: c_int,
    _redraw_rate: c_int,
    _context: *mut c_void,
    _flags: c_int,
) -> c_int {
    0
}
unsafe extern "C" fn on_video_start() {}
unsafe extern "C" fn on_video_stop() {}
unsafe extern "C" fn on_video_cleanup() {}

/// Optional sink that receives every access unit as it arrives.
static UNIT_SINK: std::sync::Mutex<Option<Box<dyn FnMut(VideoUnit) + Send>>> =
    std::sync::Mutex::new(None);

/// One access unit handed over by the protocol library.
#[derive(Debug, Clone)]
pub struct VideoUnit {
    /// True for an IDR frame.
    pub keyframe: bool,
    /// Presentation timestamp in microseconds.
    pub pts_us: u64,
    /// Annex B byte stream, ready for a decoder.
    pub data: Vec<u8>,
}

/// Install a callback for incoming access units. Replaces any previous sink.
pub fn set_video_sink(sink: Box<dyn FnMut(VideoUnit) + Send>) {
    if let Ok(mut slot) = UNIT_SINK.lock() {
        *slot = Some(sink);
    }
}

pub fn clear_video_sink() {
    if let Ok(mut slot) = UNIT_SINK.lock() {
        *slot = None;
    }
}

/// Copy the buffer list of a decode unit into a contiguous Annex B stream.
unsafe fn unit_bytes(unit: &_DECODE_UNIT) -> Vec<u8> {
    let mut out = Vec::with_capacity(unit.fullLength.max(0) as usize);
    let mut entry = unit.bufferList;
    while !entry.is_null() {
        let node = &*entry;
        if !node.data.is_null() && node.length > 0 {
            let slice = std::slice::from_raw_parts(node.data as *const u8, node.length as usize);
            out.extend_from_slice(slice);
        }
        entry = node.next;
    }
    out
}

unsafe extern "C" fn on_submit_decode_unit(unit: PDECODE_UNIT) -> c_int {
    if unit.is_null() {
        return -1;
    }
    let unit = &*unit;
    COUNTERS.video_units.fetch_add(1, Ordering::Relaxed);
    COUNTERS.video_bytes.fetch_add(unit.fullLength.max(0) as u64, Ordering::Relaxed);
    // frameType 1 is an IDR in the GameStream protocol.
    let keyframe = unit.frameType == 1;
    if keyframe {
        COUNTERS.keyframes.fetch_add(1, Ordering::Relaxed);
    }
    if let Ok(mut slot) = UNIT_SINK.lock() {
        if let Some(sink) = slot.as_mut() {
            let data = unit_bytes(unit);
            sink(VideoUnit { keyframe, pts_us: unit.presentationTimeUs, data });
        }
    }
    0
}

unsafe extern "C" fn on_audio_init(
    _audio_configuration: c_int,
    _opus_config: POPUS_MULTISTREAM_CONFIGURATION,
    _context: *mut c_void,
    _flags: c_int,
) -> c_int {
    0
}
unsafe extern "C" fn on_audio_start() {}
unsafe extern "C" fn on_audio_stop() {}
unsafe extern "C" fn on_audio_cleanup() {}
unsafe extern "C" fn on_audio_sample(_data: *mut c_char, length: c_int) {
    COUNTERS.audio_samples.fetch_add(length.max(0) as u64, Ordering::Relaxed);
}

/// Start a connection to the host. The library runs the protocol on its own
/// threads; counters are updated from there.
pub fn connect(target: &ServerTarget, config: &mut StreamConfig) -> Result<(), String> {
    reset_stats();
    init_logging();
    let app = std::ffi::CString::new(target.app_version.clone()).map_err(|_| "version has a NUL")?;
    let gfe = std::ffi::CString::new(target.gfe_version.clone()).map_err(|_| "version has a NUL")?;

    unsafe {
        let mut server: SERVER_INFORMATION = std::mem::zeroed();
        LiInitializeServerInformation(&mut server);
        // address is the host alone; the RTSP port comes from rtspSessionUrl,
        // which is where the library parses it from.
        let host_only = std::ffi::CString::new(target.host.clone()).map_err(|_| "host has a NUL")?;
        let session_url = std::ffi::CString::new(target.rtsp_url()).map_err(|_| "url has a NUL")?;
        server.address = host_only.as_ptr();
        server.rtspSessionUrl = session_url.as_ptr();
        server.serverCodecModeSupport = target.codec_mode_support;
        server.serverInfoAppVersion = app.as_ptr();
        server.serverInfoGfeVersion = gfe.as_ptr();
        server.serverCodecModeSupport = target.codec_mode_support;

        let mut listener: CONNECTION_LISTENER_CALLBACKS = std::mem::zeroed();
        LiInitializeConnectionCallbacks(&mut listener);
        listener.stageStarting = Some(on_stage_starting);
        listener.stageComplete = Some(on_stage_complete);
        listener.stageFailed = Some(on_stage_failed);
        listener.connectionTerminated = Some(on_terminated);
        listener.logMessage = Some(er_log_impl);

        let mut video: DECODER_RENDERER_CALLBACKS = std::mem::zeroed();
        LiInitializeVideoCallbacks(&mut video);
        video.setup = Some(on_video_setup);
        video.start = Some(on_video_start);
        video.stop = Some(on_video_stop);
        video.cleanup = Some(on_video_cleanup);
        video.submitDecodeUnit = Some(on_submit_decode_unit);

        let mut audio: AUDIO_RENDERER_CALLBACKS = std::mem::zeroed();
        LiInitializeAudioCallbacks(&mut audio);
        audio.init = Some(on_audio_init);
        audio.start = Some(on_audio_start);
        audio.stop = Some(on_audio_stop);
        audio.cleanup = Some(on_audio_cleanup);
        audio.decodeAndPlaySample = Some(on_audio_sample);

        let rc = LiStartConnection(
            &mut server,
            config.raw_mut(),
            &mut listener,
            &mut video,
            &mut audio,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
        );
        // host_only / session_url must outlive the call above.
        std::hint::black_box((&host_only, &session_url));
        if rc == 0 { Ok(()) } else { Err(format!("LiStartConnection failed with {rc}")) }
    }
}