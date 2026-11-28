//! Bridge between the local ffmpeg probe and the protocol capability model.
//!
//! A host must only advertise what it can actually do: the list below is filled
//! from [crate::backends::ProbeReport], which runs ffmpeg. An empty list means
//! "nothing works here" and the session layer must not offer video.

use crate::backends::ProbeReport;
use er_proto::capability::{Capabilities, EncoderCapability};

/// H.264-only surface of the current media crate.
const H264_CODEC: &str = "h264";

impl ProbeReport {
    /// Encoder capabilities for the negotiation payload.
    ///
    /// Only encoders that the probe actually listed are returned, in preference
    /// order (hardware first on platforms that have it). Sizes are the profile
    /// ceilings the pipeline is validated against.
    pub fn encoder_capabilities(
        &self,
        max_width: u32,
        max_height: u32,
        max_fps: u32,
    ) -> Vec<EncoderCapability> {
        let mut out = Vec::new();
        for name in [self.preferred_h264_encoder()] {
            let Some(name) = name else { continue };
            out.push(EncoderCapability {
                codec: H264_CODEC.to_string(),
                hardware: ProbeReport::is_hardware_encoder(name),
                backend: backend_name(name),
                max_width,
                max_height,
                max_fps,
            });
        }
        // Software fallback stays available even when a hardware encoder is
        // preferred, because hardware sessions can hit per-app limits.
        if let Some(software) = ["libx264", "h264_vaapi", "h264_nvenc", "h264_qsv"]
            .iter()
            .find(|name| self.has_encoder(name))
        {
            if out.iter().all(|cap| cap.backend != backend_name(software)) {
                out.push(EncoderCapability {
                    codec: H264_CODEC.to_string(),
                    hardware: ProbeReport::is_hardware_encoder(software),
                    backend: backend_name(software),
                    max_width,
                    max_height,
                    max_fps,
                });
            }
        }
        out
    }

    /// Capture backends that are usable on this host.
    pub fn capture_backends(&self) -> Vec<String> {
        let mut backends = Vec::new();
        for device in &self.devices {
            let name = device.input_format.to_string();
            if !backends.contains(&name) {
                backends.push(name);
            }
        }
        backends
    }

    /// Whether an Annex-B H.264 decoder is available.
    pub fn can_decode_h264(&self) -> bool {
        self.has_decoder("h264")
    }

    /// Fill the media fields of a capability document from the probe.
    ///
    /// Fields owned by other components (clipboard, files, gamepad) are left
    /// untouched so the agent can compose them.
    pub fn apply_to_capabilities(&self, caps: &mut Capabilities) {
        caps.encoders = self.encoder_capabilities(7680, 4320, 120);
        caps.decoders = if self.can_decode_h264() {
            vec![H264_CODEC.to_string()]
        } else {
            Vec::new()
        };
        caps.capture_backends = self.capture_backends();
        caps.multiple_displays = self.devices_of(crate::backends::DeviceKind::Screen).count() > 1;
        // avfoundation and gdigrab can paint the cursor; x11grab needs an
        // explicit -draw_mouse flag which this crate does not pass yet.
        caps.hardware_cursor = self
            .capture_backends()
            .iter()
            .any(|backend| backend == "avfoundation" || backend == "gdigrab");
        caps.audio_capture = self
            .devices_of(crate::backends::DeviceKind::Microphone)
            .count()
            > 0;
        caps.audio_playback = self.has_decoder("aac") || self.has_decoder("opus");
    }
}

fn backend_name(encoder: &str) -> String {
    let name = encoder.strip_prefix("lib").unwrap_or(encoder);
    match name.rsplit_once('_') {
        Some((_, suffix)) => suffix.to_string(),
        None => name.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use er_proto::capability::Platform;

    #[test]
    fn backend_names_are_stable() {
        assert_eq!(backend_name("h264_videotoolbox"), "videotoolbox");
        assert_eq!(backend_name("libx264"), "x264");
        assert_eq!(backend_name("aac"), "aac");
    }

    #[test]
    fn empty_probe_advertises_nothing() {
        let report = ProbeReport::default();
        assert!(report.encoder_capabilities(1920, 1080, 60).is_empty());
        assert!(report.capture_backends().is_empty());
        assert!(!report.can_decode_h264());
        let mut caps = Capabilities::baseline(Platform::Macos);
        report.apply_to_capabilities(&mut caps);
        assert!(caps.encoders.is_empty());
        assert!(caps.decoders.is_empty());
    }

    #[test]
    fn real_probe_advertises_the_installed_codecs() {
        let report = ProbeReport::cached();
        let caps_list = report.encoder_capabilities(1920, 1080, 60);
        assert!(!caps_list.is_empty(), "no H.264 encoder advertised");
        assert!(caps_list.iter().all(|cap| cap.codec == "h264"));
        assert!(caps_list.iter().all(|cap| cap.max_width == 1920));
        assert!(
            report.can_decode_h264(),
            "ffmpeg must provide an h264 decoder"
        );

        let mut caps = Capabilities::baseline(Platform::current());
        report.apply_to_capabilities(&mut caps);
        assert_eq!(caps.decoders, vec!["h264".to_string()]);
        assert!(!caps.encoders.is_empty());
    }
}
