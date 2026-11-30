//! Peer control messages exchanged between controller and host after the secure
//! handshake, carried as JSON inside crate::framing::FrameKind::Control.
//!
//! The peer channel is the authority for session content: it announces displays,
//! negotiates the video profile, transports input and clipboard updates, and
//! reports the statistics shown in the diagnostics UI.

use crate::capability::{Capabilities, DisplayInfo, Platform, SessionPermissions};
use crate::clipboard::ClipboardUpdate;
use crate::input::InputEvent;
use er_core::error::{EasyRemoteError, ErrorCode};
use serde::{Deserialize, Serialize};

/// Video profile negotiated for a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoProfile {
    /// "h264" | "hevc" | "av1"
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub keyframe_interval: u32,
}

impl Default for VideoProfile {
    fn default() -> Self {
        Self {
            codec: "h264".into(),
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 12_000,
            keyframe_interval: 120,
        }
    }
}

/// Round-trip timing sample from the host.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HostStats {
    pub capture_ms_x100: u32,
    pub encode_ms_x100: u32,
    pub fps_x100: u32,
    pub bitrate_kbps: u32,
    pub frames_dropped: u64,
    pub queue_depth: u32,
}

/// Timing sample reported by the controller.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ClientStats {
    pub decode_ms_x100: u32,
    pub render_ms_x100: u32,
    pub jitter_ms_x100: u32,
    pub fps_x100: u32,
    pub late_frames: u64,
    pub av_sync_ms: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PeerMessage {
    /// Controller opens the session.
    Hello {
        protocol_version: u16,
        device_name: String,
        platform: Platform,
        app_version: String,
        capabilities: Capabilities,
        requested: SessionPermissions,
    },
    /// Host accepts and describes the session.
    HelloAck {
        protocol_version: u16,
        host_name: String,
        platform: Platform,
        app_version: String,
        capabilities: Capabilities,
        granted: SessionPermissions,
        displays: Vec<DisplayInfo>,
        video: VideoProfile,
        /// Host requires an explicit PIN before injecting input.
        requires_pin: bool,
    },
    /// Host refuses.
    Reject {
        code: ErrorCode,
        message: String,
    },
    /// Optional PIN challenge for input permission.
    PinRequired {
        attempts_left: u8,
    },
    PinSubmit {
        pin: String,
    },
    PinResult {
        ok: bool,
        attempts_left: u8,
    },

    Displays {
        displays: Vec<DisplayInfo>,
    },
    SelectDisplay {
        index: u8,
    },
    /// Video profile (re)negotiation, e.g. after a resolution change.
    SetVideoProfile {
        profile: VideoProfile,
    },
    /// Ask for an IDR frame, e.g. after packet loss or a new viewer.
    RequestKeyframe {
        reason: String,
    },

    Input {
        event: InputEvent,
    },
    Clipboard {
        update: ClipboardUpdate,
    },
    ClipboardAck {
        seq: u64,
    },
    /// Clipboard sync toggled by the host during the session.
    ClipboardControl {
        enabled: bool,
    },

    Ping {
        seq: u64,
        sent_us: u64,
    },
    Pong {
        seq: u64,
        sent_us: u64,
        echo_us: u64,
    },
    HostStats {
        stats: HostStats,
    },
    ClientStats {
        stats: ClientStats,
    },
    /// Host reports a recoverable or fatal problem.
    Error {
        code: ErrorCode,
        message: String,
        fatal: bool,
    },
    /// Session shutdown with a machine readable reason.
    End {
        reason: String,
    },
}

impl PeerMessage {
    /// Encode for the control frame.
    pub fn encode(&self) -> er_core::error::Result<Vec<u8>> {
        Ok(serde_json::to_vec(self)?)
    }

    pub fn decode(payload: &[u8]) -> er_core::error::Result<Self> {
        serde_json::from_slice(payload).map_err(|err| {
            EasyRemoteError::new(ErrorCode::SessionVersionMismatch, "malformed peer message")
                .with_detail(err.to_string())
        })
    }

    pub fn name(&self) -> &'static str {
        match self {
            PeerMessage::Hello { .. } => "hello",
            PeerMessage::HelloAck { .. } => "hello_ack",
            PeerMessage::Reject { .. } => "reject",
            PeerMessage::PinRequired { .. } => "pin_required",
            PeerMessage::PinSubmit { .. } => "pin_submit",
            PeerMessage::PinResult { .. } => "pin_result",
            PeerMessage::Displays { .. } => "displays",
            PeerMessage::SelectDisplay { .. } => "select_display",
            PeerMessage::SetVideoProfile { .. } => "set_video_profile",
            PeerMessage::RequestKeyframe { .. } => "request_keyframe",
            PeerMessage::Input { .. } => "input",
            PeerMessage::Clipboard { .. } => "clipboard",
            PeerMessage::ClipboardAck { .. } => "clipboard_ack",
            PeerMessage::ClipboardControl { .. } => "clipboard_control",
            PeerMessage::Ping { .. } => "ping",
            PeerMessage::Pong { .. } => "pong",
            PeerMessage::HostStats { .. } => "host_stats",
            PeerMessage::ClientStats { .. } => "client_stats",
            PeerMessage::Error { .. } => "error",
            PeerMessage::End { .. } => "end",
        }
    }

    /// 这些消息的**载荷**不能进日志（R5）。
    ///
    /// **现状（2026-11-30）：没有调用方。** 全仓扫过，目前也没有任何地方
    /// 打印 `PeerMessage` 的载荷，所以**没有东西在漏**。
    ///
    /// 留着是因为它把「哪几类消息敏感」写成了可执行的判断：
    /// 以后谁要加一条「收到 xxx 消息」的日志，应该先问它一句，
    /// 而不是自己判断「剪贴板内容应该不算敏感吧」。
    pub fn is_sensitive(&self) -> bool {
        matches!(
            self,
            PeerMessage::Clipboard { .. }
                | PeerMessage::Input { .. }
                | PeerMessage::PinSubmit { .. }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_roundtrip() {
        let msg = PeerMessage::Hello {
            protocol_version: 1,
            device_name: "iPad".into(),
            platform: Platform::Ios,
            app_version: "0.1.0".into(),
            capabilities: Capabilities::baseline(Platform::Ios),
            requested: SessionPermissions::view_only(),
        };
        let bytes = msg.encode().unwrap();
        let back = PeerMessage::decode(&bytes).unwrap();
        assert_eq!(back, msg);
        assert_eq!(back.name(), "hello");
        assert!(!back.is_sensitive());
    }

    #[test]
    fn input_is_sensitive() {
        let msg = PeerMessage::Input {
            event: InputEvent::Key {
                code: crate::input::KeyCode::new(0x04),
                pressed: true,
                modifiers: 0,
            },
        };
        assert!(msg.is_sensitive());
    }

    #[test]
    fn malformed_input_is_version_error() {
        let err = PeerMessage::decode(b"not json").unwrap_err();
        assert_eq!(err.code, ErrorCode::SessionVersionMismatch);
    }

    #[test]
    fn profile_defaults_are_sane() {
        let p = VideoProfile::default();
        assert_eq!(p.codec, "h264");
        assert!(p.bitrate_kbps >= 1000);
    }
}
