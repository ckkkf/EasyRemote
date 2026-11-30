//! Runtime capability probe for the ffmpeg toolchain.
//!
//! Nothing in this module assumes a capability: the ffmpeg binary, its version,
//! the encoder list and the capture device list are all discovered by running
//! ffmpeg and parsing its output. A build on a machine without ffmpeg therefore
//! reports `ffmpeg: None` and an explanatory error instead of advertising a
//! codec that cannot run.
//!
//! Platform notes:
//! * macOS lists devices through the `avfoundation` input (`-list_devices`);
//! * Linux uses `x11grab` for the screen and `/dev/video*` for cameras;
//! * Windows uses `gdigrab` for the desktop.
//!
//! The Linux and Windows branches are compiled only on their own platforms and
//! are not exercised by the macOS test suite.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// Kind of capture device reported by ffmpeg.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Screen,
    Camera,
    Microphone,
    Other,
}

impl DeviceKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            DeviceKind::Screen => "screen",
            DeviceKind::Camera => "camera",
            DeviceKind::Microphone => "microphone",
            DeviceKind::Other => "other",
        }
    }
}

/// One capture device as reported by the platform input backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureDevice {
    /// Index in the platform input namespace (avfoundation device index).
    pub index: u32,
    pub name: String,
    pub kind: DeviceKind,
    /// ffmpeg input format that addresses this device ("avfoundation", ...).
    pub input_format: &'static str,
}

/// The ffmpeg binary that was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfmpegInstall {
    pub path: PathBuf,
    /// First line of `ffmpeg -version`.
    pub version: String,
}

/// Result of probing the local toolchain.
#[derive(Debug, Clone, Default)]
pub struct ProbeReport {
    pub ffmpeg: Option<FfmpegInstall>,
    /// All encoder names reported by `ffmpeg -encoders`.
    pub encoders: Vec<String>,
    /// All decoder names reported by `ffmpeg -decoders`.
    pub decoders: Vec<String>,
    pub devices: Vec<CaptureDevice>,
    /// Non-fatal problems encountered while probing.
    pub errors: Vec<String>,
}

/// Screen input format of the current platform.
pub const SCREEN_INPUT_FORMAT: &str = if cfg!(target_os = "macos") {
    "avfoundation"
} else if cfg!(target_os = "windows") {
    "gdigrab"
} else {
    "x11grab"
};

/// Candidate H.264 encoders in preference order for the current platform.
const H264_CANDIDATES: &[&str] = if cfg!(target_os = "macos") {
    &["h264_videotoolbox", "libx264"]
} else if cfg!(target_os = "windows") {
    &["h264_nvenc", "h264_qsv", "h264_amf", "libx264"]
} else {
    &["h264_vaapi", "h264_nvenc", "libx264"]
};

impl ProbeReport {
    /// Probe the ffmpeg found on `PATH` (or at `explicit_path`).
    pub fn detect(ffmpeg: Option<&Path>) -> Self {
        let mut report = Self::default();
        let Some(path) = resolve_ffmpeg(ffmpeg) else {
            report.errors.push(match ffmpeg {
                Some(path) => format!("{} does not exist or is not executable", path.display()),
                None => "ffmpeg was not found on PATH".to_string(),
            });
            return report;
        };
        let version = match run_tool(&path, &["-hide_banner", "-version"]) {
            Ok(output) => {
                let text = String::from_utf8_lossy(&output.stdout).to_string();
                parse_ffmpeg_version(&text)
            }
            Err(err) => {
                report.errors.push(format!("ffmpeg -version failed: {err}"));
                None
            }
        };
        report.ffmpeg = Some(FfmpegInstall {
            path: path.clone(),
            version: version.unwrap_or_default(),
        });

        match run_tool(&path, &["-hide_banner", "-encoders"]) {
            Ok(output) => {
                let text = String::from_utf8_lossy(&output.stdout).to_string();
                report.encoders = parse_encoder_list(&text);
            }
            Err(err) => report
                .errors
                .push(format!("ffmpeg -encoders failed: {err}")),
        }

        // -decoders uses the same row layout as -encoders.
        match run_tool(&path, &["-hide_banner", "-decoders"]) {
            Ok(output) => {
                let text = String::from_utf8_lossy(&output.stdout).to_string();
                report.decoders = parse_encoder_list(&text);
            }
            Err(err) => report
                .errors
                .push(format!("ffmpeg -decoders failed: {err}")),
        }

        match list_devices(&path) {
            Ok((devices, warning)) => {
                report.devices = devices;
                if let Some(warning) = warning {
                    report.errors.push(warning);
                }
            }
            Err(err) => report.errors.push(err),
        }
        report
    }

    /// Process-wide cached probe: probing spawns ffmpeg three times, which is
    /// fine once per process but wasteful per session.
    pub fn cached() -> &'static ProbeReport {
        static CACHE: OnceLock<ProbeReport> = OnceLock::new();
        CACHE.get_or_init(|| ProbeReport::detect(None))
    }

    pub fn ffmpeg_path(&self) -> Option<&Path> {
        self.ffmpeg.as_ref().map(|install| install.path.as_path())
    }

    pub fn has_encoder(&self, name: &str) -> bool {
        self.encoders.iter().any(|encoder| encoder == name)
    }

    pub fn has_decoder(&self, name: &str) -> bool {
        self.decoders.iter().any(|decoder| decoder == name)
    }

    /// Best available H.264 encoder, or `None` when ffmpeg exposes none.
    pub fn preferred_h264_encoder(&self) -> Option<&'static str> {
        H264_CANDIDATES
            .iter()
            .copied()
            .find(|name| self.has_encoder(name))
    }

    /// Whether an encoder name denotes a hardware accelerated codec.
    pub fn is_hardware_encoder(name: &str) -> bool {
        [
            "videotoolbox",
            "nvenc",
            "qsv",
            "vaapi",
            "amf",
            "mediacodec",
            "mediafoundation",
        ]
        .iter()
        .any(|marker| name.contains(marker))
    }

    pub fn devices_of(&self, kind: DeviceKind) -> impl Iterator<Item = &CaptureDevice> {
        self.devices
            .iter()
            .filter(move |device| device.kind == kind)
    }

    /// Screen device for the requested display ordinal (0-based).
    pub fn screen_device(&self, display_index: u8) -> Option<&CaptureDevice> {
        self.devices
            .iter()
            .filter(|device| device.kind == DeviceKind::Screen)
            .nth(display_index as usize)
    }

    /// One-line summary for logs and capability advertisements.
    pub fn summary(&self) -> String {
        let version = self
            .ffmpeg
            .as_ref()
            .map(|install| install.version.as_str())
            .unwrap_or("ffmpeg not found");
        format!(
            "{version}; {} encoders; {} capture devices",
            self.encoders.len(),
            self.devices.len()
        )
    }
}

fn resolve_ffmpeg(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return if is_executable(path) {
            Some(path.to_path_buf())
        } else {
            None
        };
    }
    let paths = std::env::var_os("PATH")?;
    // Windows binaries carry the extension, so the bare name never exists and a
    // lookup that only tried "ffmpeg" would report "not found" on a machine that
    // has ffmpeg installed.
    const NAMES: &[&str] = if cfg!(windows) {
        &["ffmpeg.exe", "ffmpeg"]
    } else {
        &["ffmpeg"]
    };
    std::env::split_paths(&paths)
        .flat_map(|dir| NAMES.iter().map(move |name| dir.join(name)))
        .find(|candidate| is_executable(candidate))
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(path) {
        Ok(meta) => meta.is_file() && meta.permissions().mode() & 0o111 != 0,
        Err(_) => false,
    }
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

fn run_tool(path: &Path, args: &[&str]) -> std::io::Result<std::process::Output> {
    Command::new(path).args(args).output()
}

/// First line of `ffmpeg -version`, trimmed.
pub fn parse_ffmpeg_version(output: &str) -> Option<String> {
    output
        .lines()
        .next()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
}

/// Encoder names from `ffmpeg -encoders`.
///
/// The listing is a legend (` ------\n V..... = Video\n ...`), a separator and
/// then rows of `flags name description`.
pub fn parse_encoder_list(output: &str) -> Vec<String> {
    let mut names = BTreeSet::new();
    for line in output.lines() {
        let mut parts = line.split_whitespace();
        let Some(flags) = parts.next() else { continue };
        let Some(name) = parts.next() else { continue };
        // Rows are `FLAGS name description` with exactly six flag characters,
        // e.g. "V....D libx264". Legend rows use the same width but their second
        // token is '=' followed by a description.
        if flags.len() != 6 || name.starts_with('=') {
            continue;
        }
        if !flags
            .chars()
            .all(|c| matches!(c, 'V' | 'A' | 'S' | 'D' | 'F' | 'X' | 'B' | '.'))
        {
            continue;
        }
        names.insert(name.to_string());
    }
    names.into_iter().collect()
}

/// Names of the demuxers (input formats) listed by `ffmpeg -formats`.
///
/// Rows are `FLAGS name[,name...] description`, where FLAGS contains `D` when
/// the format can be demuxed, `E` when it can be muxed, or both; legend rows
/// use `D.` / `.E` and are skipped because `.` is not a flag this parser
/// accepts.
pub fn parse_input_formats(output: &str) -> Vec<String> {
    let mut names = BTreeSet::new();
    for line in output.lines() {
        let mut parts = line.split_whitespace();
        let Some(flags) = parts.next() else { continue };
        let Some(list) = parts.next() else { continue };
        if flags.is_empty() || flags.len() > 4 {
            continue;
        }
        if !flags.chars().all(|c| matches!(c, 'D' | 'E')) {
            continue;
        }
        if !flags.contains('D') || list.starts_with('=') {
            continue;
        }
        for name in list.split(',') {
            if !name.is_empty() {
                names.insert(name.to_string());
            }
        }
    }
    names.into_iter().collect()
}

/// Parse `ffmpeg -f avfoundation -list_devices true` stderr.
pub fn parse_avfoundation_devices(stderr: &str) -> Vec<CaptureDevice> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Section {
        None,
        Video,
        Audio,
    }
    let mut section = Section::None;
    let mut devices = Vec::new();
    for line in stderr.lines() {
        if line.contains("video devices:") {
            section = Section::Video;
            continue;
        }
        if line.contains("audio devices:") {
            section = Section::Audio;
            continue;
        }
        let Some(rest) = line.split("] [").nth(1) else {
            continue;
        };
        let Some(close) = rest.find(']') else {
            continue;
        };
        let Ok(index) = rest[..close].trim().parse::<u32>() else {
            continue;
        };
        let name = rest[close + 1..].trim().to_string();
        if name.is_empty() {
            continue;
        }
        let kind = match section {
            Section::Video if name.to_ascii_lowercase().contains("capture screen") => {
                DeviceKind::Screen
            }
            Section::Video => DeviceKind::Camera,
            Section::Audio => DeviceKind::Microphone,
            Section::None => DeviceKind::Other,
        };
        devices.push(CaptureDevice {
            index,
            name,
            kind,
            input_format: "avfoundation",
        });
    }
    devices
}

#[cfg(target_os = "macos")]
fn list_devices(ffmpeg: &Path) -> Result<(Vec<CaptureDevice>, Option<String>), String> {
    let output = Command::new(ffmpeg)
        .args([
            "-hide_banner",
            "-f",
            "avfoundation",
            "-list_devices",
            "true",
            "-i",
            "",
        ])
        .output()
        .map_err(|err| format!("cannot list avfoundation devices: {err}"))?;
    // ffmpeg returns a non-zero status after listing devices because no input
    // was opened; that is expected.
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let devices = parse_avfoundation_devices(&stderr);
    let warning = if devices.is_empty() {
        Some("avfoundation reported no capture devices".to_string())
    } else {
        None
    };
    Ok((devices, warning))
}

#[cfg(target_os = "linux")]
fn list_devices(ffmpeg: &Path) -> Result<(Vec<CaptureDevice>, Option<String>), String> {
    let _ = ffmpeg;
    let mut devices = Vec::new();
    if std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some() {
        let display = std::env::var("DISPLAY").unwrap_or_else(|_| ":0".to_string());
        devices.push(CaptureDevice {
            index: 0,
            name: format!("X11 display {display}"),
            kind: DeviceKind::Screen,
            input_format: "x11grab",
        });
    }
    if let Ok(entries) = std::fs::read_dir("/dev") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if let Some(suffix) = name.strip_prefix("video") {
                if let Ok(index) = suffix.parse::<u32>() {
                    devices.push(CaptureDevice {
                        index,
                        name: format!("/dev/{name}"),
                        kind: DeviceKind::Camera,
                        input_format: "v4l2",
                    });
                }
            }
        }
    }
    let warning = if devices.is_empty() {
        Some("no x11grab or v4l2 capture device found".to_string())
    } else {
        None
    };
    Ok((devices, warning))
}

#[cfg(target_os = "windows")]
fn list_devices(ffmpeg: &Path) -> Result<(Vec<CaptureDevice>, Option<String>), String> {
    // gdigrab has no device enumeration (avfoundation and android_camera have
    // their own `-list_devices` option), so the honest probe is "does this
    // ffmpeg build ship the gdigrab demuxer?" — a real query against the
    // installed binary, not an assumption. Whether the desktop can actually be
    // opened is decided when capture starts, with ffmpeg's own stderr attached.
    let output = Command::new(ffmpeg)
        .args(["-hide_banner", "-formats"])
        .output()
        .map_err(|err| format!("cannot list ffmpeg input formats: {err}"))?;
    let text = String::from_utf8_lossy(&output.stdout).to_string();
    let formats = parse_input_formats(&text);
    if !formats.iter().any(|name| name == "gdigrab") {
        return Err(format!(
            "{} has no gdigrab input ({} demuxers listed)",
            ffmpeg.display(),
            formats.len()
        ));
    }
    Ok((
        vec![CaptureDevice {
            index: 0,
            name: "desktop".to_string(),
            kind: DeviceKind::Screen,
            input_format: "gdigrab",
        }],
        None,
    ))
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn list_devices(_ffmpeg: &Path) -> Result<(Vec<CaptureDevice>, Option<String>), String> {
    Err("capture is not implemented on this platform".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENCODER_FIXTURE: &str = "Encoders:
 V..... = Video
 A..... = Audio
 S..... = Subtitle
 .F.... = Frame-level multithreading
 ..S... = Slice-level multithreading
 ...X.. = Codec is experimental
 ....B. = Supports draw_horiz_band
 .....D = Supports direct rendering method 1
 ------
 V....D libx264              libx264 H.264 / AVC / MPEG-4 AVC / MPEG-4 part 10 (codec h264)
 V....D h264_videotoolbox    VideoToolbox H.264 Encoder (codec h264)
 A....D aac                  AAC (Advanced Audio Coding)
 A....D libopus              libopus Opus (codec opus)
";

    const DEVICE_FIXTURE: &str = "[AVFoundation indev @ 0x7f] AVFoundation video devices:
[AVFoundation indev @ 0x7f] [0] FaceTime HD Camera
[AVFoundation indev @ 0x7f] [1] Capture screen 0
[AVFoundation indev @ 0x7f] AVFoundation audio devices:
[AVFoundation indev @ 0x7f] [0] MacBook Pro Microphone
";

    #[test]
    fn parses_encoder_rows_and_ignores_the_legend() {
        let encoders = parse_encoder_list(ENCODER_FIXTURE);
        assert!(encoders.contains(&"libx264".to_string()));
        assert!(encoders.contains(&"h264_videotoolbox".to_string()));
        assert!(encoders.contains(&"aac".to_string()));
        assert!(
            !encoders.iter().any(|name| name == "="),
            "legend leaked: {encoders:?}"
        );
    }

    #[test]
    fn parses_avfoundation_devices_with_kinds() {
        let devices = parse_avfoundation_devices(DEVICE_FIXTURE);
        assert_eq!(devices.len(), 3);
        assert_eq!(devices[0].kind, DeviceKind::Camera);
        assert_eq!(devices[0].index, 0);
        assert_eq!(devices[1].kind, DeviceKind::Screen);
        assert_eq!(devices[1].name, "Capture screen 0");
        assert_eq!(devices[1].input_format, "avfoundation");
        assert_eq!(devices[2].kind, DeviceKind::Microphone);
        assert_eq!(devices[2].index, 0);
    }

    const FORMAT_FIXTURE: &str = "File formats:
 D. = Demuxing supported
 .E = Muxing supported
 --
 DE avfoundation     AVFoundation input device
 DE gdigrab          GDI API Windows frame grabber
 DE x11grab          X11 screen capture, using XCB
  E mov,mp4,m4a,3gp,3g2,mj2 QuickTime / MOV
 D  3dostr           3DO STR
";

    #[test]
    fn parses_demuxer_names_from_the_formats_table() {
        let formats = parse_input_formats(FORMAT_FIXTURE);
        assert!(formats.contains(&"gdigrab".to_string()));
        assert!(formats.contains(&"avfoundation".to_string()));
        assert!(formats.contains(&"x11grab".to_string()));
        assert!(formats.contains(&"3dostr".to_string()));
        // Mux-only rows and the legend must not leak into the list.
        assert!(!formats.contains(&"mov".to_string()));
        assert!(
            !formats.iter().any(|name| name == "="),
            "legend leaked: {formats:?}"
        );
        assert!(parse_input_formats("").is_empty());
    }

    #[test]
    fn parses_version_line() {
        let text =
            "ffmpeg version 9.0.2 Copyright (c) 2000-2026 the FFmpeg developers\nbuilt with ...";
        assert_eq!(
            parse_ffmpeg_version(text),
            Some("ffmpeg version 9.0.2 Copyright (c) 2000-2026 the FFmpeg developers".to_string())
        );
        assert_eq!(parse_ffmpeg_version(""), None);
    }

    #[test]
    fn detect_finds_the_installed_ffmpeg() {
        let report = ProbeReport::detect(None);
        let ffmpeg = report
            .ffmpeg
            .as_ref()
            .expect("ffmpeg must be installed for er-media tests");
        assert!(
            ffmpeg.version.contains("ffmpeg version"),
            "unexpected version: {}",
            ffmpeg.version
        );
        assert!(report.ffmpeg_path().is_some());
        // The probe must have discovered real encoders, not a hard-coded list.
        assert!(
            report.encoders.len() > 20,
            "too few encoders: {}",
            report.encoders.len()
        );
        let preferred = report
            .preferred_h264_encoder()
            .expect("an H.264 encoder must exist");
        assert!(report.has_encoder(preferred));
        assert!(report.summary().contains("encoders"));
    }

    #[test]
    fn detect_reports_missing_binary_without_panicking() {
        let report = ProbeReport::detect(Some(Path::new("/nonexistent/ffmpeg")));
        assert!(report.ffmpeg.is_none());
        assert!(report.encoders.is_empty());
        assert!(!report.errors.is_empty());
        assert_eq!(report.preferred_h264_encoder(), None);
        assert_eq!(
            report.summary(),
            "ffmpeg not found; 0 encoders; 0 capture devices"
        );
    }

    #[test]
    fn preferred_encoder_is_hardware_when_available() {
        let report = ProbeReport::cached();
        assert!(report.ffmpeg.is_some());
        if report.has_encoder("h264_videotoolbox") {
            assert_eq!(report.preferred_h264_encoder(), Some("h264_videotoolbox"));
            assert!(ProbeReport::is_hardware_encoder("h264_videotoolbox"));
        }
        assert!(!ProbeReport::is_hardware_encoder("libx264"));
    }

    #[test]
    fn screen_device_lookup_does_not_panic_on_empty_probe() {
        let report = ProbeReport::default();
        assert!(report.screen_device(0).is_none());
        assert_eq!(report.devices_of(DeviceKind::Screen).count(), 0);
    }
}
