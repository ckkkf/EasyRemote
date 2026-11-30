//! Shared node plumbing for the two binaries: configuration, secret storage,
//! device enrolment and candidate helpers.
//!
//! The configuration is JSON so it needs no extra parser. Everything that
//! carries a credential is written with mode 0600 on Unix:
//!
//! * \`identity.json\` - long-term Ed25519/X25519 keys (written by er-crypto),
//! * \`device.json\` - the device id and the one-time device token issued at
//!   registration.
//!
//! Passwords are only used to obtain access tokens; they are never persisted.

use er_agent::control::ControlClient;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::DeviceId;
use er_crypto::identity::{encode_public_key, DeviceIdentity};
use er_mesh::MeshConfig;
use er_proto::api::{CandidateDto, DeviceDto};
use er_proto::capability::{Capabilities, Platform};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};

use crate::duplex::CaptureSourceKind;

/// Configuration shared by \`er-hostd\` and \`er-control\`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NodeConfig {
    /// Control-plane base URL, e.g. \`http://127.0.0.1:8080\`.
    pub server_url: String,
    pub email: String,
    pub password: String,
    /// Name this node registers under.
    pub device_name: String,
    /// Directory for the identity and the device token.
    pub data_dir: PathBuf,
    /// Directory received files are written to (host only).
    pub receive_dir: PathBuf,
    /// Host: approve every incoming session automatically.
    pub auto_approve: bool,
    /// Host: publish/apply the text clipboard.
    pub clipboard_enabled: bool,
    /// Host: allow the controller to overwrite the local clipboard. Off by
    /// default because receiving writes is the invasive direction.
    pub clipboard_allow_remote_write: bool,
    /// Controller: accept clipboard text from the host.
    pub clipboard_accept: bool,
    /// Host: close the session when the controller has been silent this many
    /// seconds. 0 disables the bound (not recommended: a killed controller
    /// never sends `End`).
    pub idle_timeout_secs: u64,
    pub capture_width: u32,
    pub capture_height: u32,
    pub capture_fps: u32,
    pub capture_source: CaptureSourceKind,
    pub bitrate_kbps: u32,
    pub gop: u32,
    /// Host: stop after this many encoded frames (None = run until the session ends).
    pub max_frames: Option<u64>,
    /// Controller: how long to wait for the host's approval.
    pub approve_timeout_secs: u64,
    /// Controller: how long to keep the session open before finishing.
    pub session_secs: u64,
    /// Optional STUN servers passed to candidate gathering.
    pub stun_servers: Vec<String>,
    /// Local IP the UDP media socket binds to (default 0.0.0.0).
    ///
    /// Two nodes on one machine can be pinned to distinct loopback/LAN addresses
    /// so a drill can prove they do not share a socket (scripts/drill_two_hosts.sh).
    pub bind_addr: Option<IpAddr>,
    /// Host: allow the WebSocket media fallback for browser controllers.
    ///
    /// A browser cannot open the UDP peer session, so the host publishes its
    /// frames through the control plane's media bridge whenever the peer
    /// announces itself as Platform::Web. Turning this off means browser
    /// sessions can no longer show a picture (they can still manage devices).
    pub web_media: bool,
    /// Run the bundled Sunshine host engine (capture, encode, GameStream).
    pub sunshine_enabled: bool,
    /// Base port for Sunshine's port block; the rest are derived from it.
    pub sunshine_base_port: u16,
    /// Preferred encoder name passed to Sunshine (empty = its own choice).
    pub sunshine_encoder: String,
    /// Optional PIN a controller must submit before it may control this host.
    ///
    /// Empty disables the gate. Watching (video) is allowed before the PIN; only
    /// input is refused, so a viewer can confirm they reached the right machine
    /// before typing the code the host user reads out.
    pub session_pin: String,
    /// How long the host keeps the session open for a controller to join after
    /// it approves. A browser needs a few seconds to load the console and open
    /// the media bridge, so 10 s was far too short; the default is 60 s.
    pub browser_join_timeout_secs: u64,
    /// Join the account's EasyTier network in-process so peers on different NATs
    /// can reach this node without the user configuring any network.
    pub mesh_enabled: bool,
    /// Mesh settings (network identity, rendezvous peers, listeners).
    pub mesh: MeshConfig,
}

impl Default for NodeConfig {
    fn default() -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            server_url: "http://127.0.0.1:8080".to_string(),
            email: String::new(),
            password: String::new(),
            device_name: "easyremote-node".to_string(),
            data_dir: home.join(".easyremote"),
            receive_dir: home.join("Downloads").join("EasyRemote"),
            auto_approve: true,
            clipboard_enabled: false,
            clipboard_allow_remote_write: false,
            clipboard_accept: true,
            idle_timeout_secs: 45,
            capture_width: 1280,
            capture_height: 720,
            capture_fps: 30,
            capture_source: CaptureSourceKind::Platform,
            bitrate_kbps: 4_000,
            gop: 60,
            max_frames: None,
            approve_timeout_secs: 120,
            session_secs: 30,
            stun_servers: Vec::new(),
            bind_addr: None,
            web_media: true,
            session_pin: String::new(),
            sunshine_enabled: true,
            sunshine_base_port: 57_989,
            sunshine_encoder: String::new(),
            browser_join_timeout_secs: 60,
            mesh_enabled: false,
            mesh: MeshConfig::default(),
        }
    }
}

impl NodeConfig {
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let raw = std::fs::read_to_string(path.as_ref()).map_err(|err| {
            EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                format!("cannot read {}: {err}", path.as_ref().display()),
            )
        })?;
        let cfg: NodeConfig = serde_json::from_str(&raw).map_err(|err| {
            EasyRemoteError::new(ErrorCode::ConfigInvalid, "configuration is not valid JSON")
                .with_detail(err.to_string())
        })?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<()> {
        if self.server_url.trim().is_empty() {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "server_url must not be empty",
            ));
        }
        if self.email.trim().is_empty() || self.password.is_empty() {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "email and password are required to obtain an access token",
            ));
        }
        if self.device_name.trim().is_empty() {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "device_name must not be empty",
            ));
        }
        if self.mesh_enabled {
            self.mesh.validate().map_err(|err| {
                EasyRemoteError::new(ErrorCode::ConfigInvalid, "mesh configuration is invalid")
                    .with_detail(err.to_string())
            })?;
        }
        if self.capture_width == 0
            || self.capture_height == 0
            || !self.capture_width.is_multiple_of(2)
            || !self.capture_height.is_multiple_of(2)
        {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "capture width/height must be even and positive",
            ));
        }
        if !(1..=120).contains(&self.capture_fps) {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "capture_fps outside 1..=120",
            ));
        }
        if !self.session_pin.is_empty()
            && (self.session_pin.len() < 4
                || self.session_pin.len() > 12
                || !self.session_pin.chars().all(|c| c.is_ascii_digit()))
        {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "session_pin must be 4..=12 ASCII digits (or empty to disable)",
            ));
        }
        if !(5..=600).contains(&self.browser_join_timeout_secs) {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "browser_join_timeout_secs must be within 5..=600",
            ));
        }
        if self.bitrate_kbps < 32 {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "bitrate_kbps must be at least 32",
            ));
        }
        if self.idle_timeout_secs > 3600 {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "idle_timeout_secs must be 0 (disabled) or at most 3600",
            ));
        }
        if self.data_dir.as_os_str().is_empty() {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                "data_dir must not be empty",
            ));
        }
        Ok(())
    }

    /// WebSocket signalling URL derived from the HTTP base URL.
    pub fn ws_url(&self) -> String {
        let base = self.server_url.trim_end_matches('/');
        let base = if let Some(rest) = base.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = base.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            base.to_string()
        };
        format!("{base}/api/v1/ws")
    }

    pub fn identity_path(&self) -> PathBuf {
        self.data_dir.join("identity.json")
    }

    /// WebSocket media bridge URL for one session, derived from server_url.
    ///
    /// Mirrors ws_url: http -> ws, https -> wss, and the path is the route the
    /// control plane serves (see er-server routes).
    pub fn media_bridge_url(&self, session: er_core::ids::SessionId) -> String {
        let base = self.server_url.trim_end_matches('/');
        let base = if let Some(rest) = base.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = base.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            base.to_string()
        };
        format!("{base}/api/v1/sessions/{session}/media")
    }

    /// Directory the host writes one JSON report per finished session to.
    pub fn session_report_dir(&self) -> PathBuf {
        self.data_dir.join("sessions")
    }
}

/// The device identity + token this node enrolled with.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredDevice {
    pub device_id: String,
    pub device_name: String,
    pub device_token: String,
    /// 请求签名密钥（P2-T6）。**只在注册响应里出现一次**，丢了得重新注册设备。
    ///
    /// `#[serde(default)]`：老版本写下的 `device.json` 里没有这个字段，
    /// 读的时候给 `None` 而不是报错——升级不该让已注册的机器失效。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing_key: Option<String>,
    /// 设备指纹（P2-T7）：注册响应里 `device.fingerprint` 那一项。
    ///
    /// 服务端开了 `require_fingerprint` 时，每个设备令牌请求都要带它，
    /// 否则 403（令牌换了机器就失效）。同样 `#[serde(default)]`：
    /// 老 `device.json` 没有这一项。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
}

impl StoredDevice {
    pub fn device_id(&self) -> Result<DeviceId> {
        self.device_id.parse().map_err(|err| {
            EasyRemoteError::new(
                ErrorCode::AuthTokenInvalid,
                "stored device id is not a valid identifier",
            )
            .with_detail(format!("{err:?}"))
        })
    }

    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("device.json")
    }

    pub fn load(data_dir: &Path) -> Result<Option<Self>> {
        let path = Self::path(data_dir);
        if !path.exists() {
            return Ok(None);
        }
        let raw = std::fs::read_to_string(&path).map_err(|err| {
            EasyRemoteError::new(
                ErrorCode::InternalStorage,
                format!("cannot read {}: {err}", path.display()),
            )
        })?;
        let stored: Self = serde_json::from_str(&raw).map_err(|err| {
            EasyRemoteError::new(ErrorCode::InternalStorage, "device.json is malformed")
                .with_detail(err.to_string())
        })?;
        Ok(Some(stored))
    }

    pub fn save(&self, data_dir: &Path) -> Result<()> {
        std::fs::create_dir_all(data_dir).map_err(|err| {
            EasyRemoteError::new(
                ErrorCode::InternalStorage,
                format!("cannot create {}: {err}", data_dir.display()),
            )
        })?;
        let path = Self::path(data_dir);
        let body = serde_json::to_vec_pretty(self)?;
        let tmp = path.with_extension("tmp");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp).map_err(|err| {
            EasyRemoteError::new(
                ErrorCode::InternalStorage,
                format!("cannot write {}: {err}", tmp.display()),
            )
        })?;
        file.write_all(&body).map_err(|err| {
            EasyRemoteError::new(ErrorCode::InternalStorage, format!("write failed: {err}"))
        })?;
        file.sync_all().ok();
        std::fs::rename(&tmp, &path).map_err(|err| {
            EasyRemoteError::new(
                ErrorCode::InternalStorage,
                format!("cannot publish {}: {err}", path.display()),
            )
        })?;
        Ok(())
    }
}

/// Log in, then reuse the stored device token or register this device once.
pub async fn ensure_device(
    config: &NodeConfig,
    client: &mut ControlClient,
    identity: &DeviceIdentity,
) -> Result<StoredDevice> {
    client.login(&config.email, &config.password).await?;
    if let Some(stored) = StoredDevice::load(&config.data_dir)? {
        client.set_device_token(stored.device_token.clone());
        return Ok(stored);
    }
    let registered = client
        .register_device(
            &config.device_name,
            Capabilities::baseline(Platform::current()),
            &encode_public_key(&identity.public_key()),
        )
        .await?;
    let stored = StoredDevice {
        device_id: registered.device.id.to_string(),
        device_name: registered.device.name.clone(),
        device_token: registered.device_token,
        // 签名密钥只有这一次机会：存下来，之后每个设备令牌请求都要用它。
        // 服务端总是下发非空值；空串当作「没有」处理，免得存一个用不了的密钥。
        signing_key: Some(registered.signing_key).filter(|key| !key.is_empty()),
        fingerprint: Some(registered.device.fingerprint.clone()).filter(|value| !value.is_empty()),
    };
    stored.save(&config.data_dir)?;
    Ok(stored)
}

/// Bind the media UDP socket for this node.
///
/// The default is the wildcard address; a configured [NodeConfig::bind_addr]
/// pins the socket to one local IP so two nodes on the same machine cannot
/// accidentally share (or steal) each other's traffic.
pub async fn bind_media_socket(bind_addr: Option<IpAddr>) -> Result<tokio::net::UdpSocket> {
    let addr = SocketAddr::new(bind_addr.unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED)), 0);
    tokio::net::UdpSocket::bind(addr)
        .await
        .map_err(|err| EasyRemoteError::new(ErrorCode::NetNoCandidatePair, err.to_string()))
}

/// Host candidates for a bound socket, plus loopback so two processes on one
/// machine can connect without a LAN.
///
/// The loopback candidate is only added when the socket is bound to the
/// wildcard address: a socket pinned to one IP does not listen on 127.0.0.1.
pub fn dial_candidates(socket_addr: SocketAddr) -> Vec<CandidateDto> {
    let mut candidates: Vec<CandidateDto> = er_net::candidate::host_candidates(socket_addr)
        .iter()
        .map(|candidate| candidate.to_dto())
        .collect();
    if !candidates
        .iter()
        .any(|candidate| candidate.address == socket_addr.to_string())
    {
        candidates.push(CandidateDto {
            kind: "host".to_string(),
            address: socket_addr.to_string(),
            priority: 100,
            protocol: "udp".to_string(),
            related: None,
        });
    }
    let loopback = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), socket_addr.port());
    if socket_addr.ip().is_unspecified()
        && !candidates
            .iter()
            .any(|candidate| candidate.address == loopback.to_string())
    {
        candidates.push(CandidateDto {
            kind: "host".to_string(),
            address: loopback.to_string(),
            priority: 100,
            protocol: "udp".to_string(),
            related: None,
        });
    }
    candidates
}

/// Candidates published for a bound media socket: host candidates plus the STUN
/// server-reflexive mapping learned over that same socket.
///
/// The mapping matters across networks: on a LAN the host candidates suffice,
/// but between two machines behind different NATs only the server-reflexive
/// address can be dialled, and querying STUN over the media socket keeps the
/// NAT binding that the peer's probes will hit. When no STUN server is
/// configured the published list is exactly what [`dial_candidates`] returned
/// before, so single-machine and LAN runs are unaffected.
pub async fn session_candidates(
    socket: &tokio::net::UdpSocket,
    stun_servers: &[String],
    timeout: std::time::Duration,
) -> Vec<CandidateDto> {
    let Ok(local) = socket.local_addr() else {
        tracing::warn!("cannot read the media socket address; publishing no candidates");
        return Vec::new();
    };
    let mut candidates = dial_candidates(local);
    if stun_servers.is_empty() {
        return candidates;
    }
    match er_net::candidate::gather(socket, stun_servers, timeout).await {
        Ok(gathered) => {
            for candidate in gathered {
                if candidate.kind != er_net::candidate::CandidateKind::ServerReflexive {
                    continue;
                }
                let address = candidate.address.to_string();
                if candidates
                    .iter()
                    .any(|existing| existing.address == address)
                {
                    continue;
                }
                candidates.push(candidate.to_dto());
            }
        }
        Err(err) => {
            // A failed STUN query is not fatal: LAN and relay paths remain.
            tracing::warn!(error = %err, "STUN gathering failed; publishing host candidates only");
        }
    }
    candidates
}

/// Peer addresses from a merged candidate list, excluding our own socket.
pub fn peer_addresses(candidates: &[CandidateDto], own: SocketAddr) -> Vec<SocketAddr> {
    let mut out = Vec::new();
    for candidate in candidates {
        if let Ok(addr) = candidate.address.parse::<SocketAddr>() {
            if addr != own && !out.contains(&addr) {
                out.push(addr);
            }
        }
    }
    out
}

/// Write one JSON report per session so an operator (and the browser end-to-end
/// test) can read measured counters after the session ended.
pub fn write_session_report<T: Serialize>(
    dir: &Path,
    session: &str,
    report: &T,
) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).map_err(|err| {
        EasyRemoteError::new(
            ErrorCode::InternalStorage,
            format!("cannot create {}: {err}", dir.display()),
        )
    })?;
    let path = dir.join(format!("{session}.json"));
    let body = serde_json::to_vec_pretty(report)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &body).map_err(|err| {
        EasyRemoteError::new(
            ErrorCode::InternalStorage,
            format!("cannot write {}: {err}", tmp.display()),
        )
    })?;
    std::fs::rename(&tmp, &path).map_err(|err| {
        EasyRemoteError::new(
            ErrorCode::InternalStorage,
            format!("cannot publish {}: {err}", path.display()),
        )
    })?;
    Ok(path)
}

/// Find a device by id or name in the account's device list.
pub fn find_device<'a>(devices: &'a [DeviceDto], selector: &str) -> Option<&'a DeviceDto> {
    devices
        .iter()
        .find(|device| device.id.to_string() == selector || device.name == selector)
}

/// Human readable relay endpoint parse: "host:port".
pub fn parse_endpoint(raw: &str) -> Option<SocketAddr> {
    raw.parse().ok()
}
#[cfg(test)]
mod tests {
    use super::*;

    /// Advertising 127.0.0.1 is only correct for a wildcard socket: a socket
    /// pinned to one IP does not listen on loopback.
    #[test]
    fn dial_candidates_only_advertise_loopback_for_a_wildcard_socket() {
        let wildcard: SocketAddr = "0.0.0.0:40000".parse().expect("wildcard");
        let list = dial_candidates(wildcard);
        assert_eq!(
            list.iter()
                .filter(|candidate| candidate.address == "127.0.0.1:40000")
                .count(),
            1,
            "a wildcard socket is reachable over loopback exactly once: {list:?}"
        );

        let pinned: SocketAddr = "127.0.0.2:40000".parse().expect("pinned");
        let list = dial_candidates(pinned);
        assert_eq!(
            list.len(),
            1,
            "a pinned socket advertises only itself: {list:?}"
        );
        assert_eq!(list[0].address, "127.0.0.2:40000");
    }

    /// Without STUN servers the published list must be exactly what the local
    /// socket implies: no extra query, no behaviour change for LAN runs.
    #[tokio::test]
    async fn session_candidates_without_stun_match_the_host_candidates() {
        let socket = bind_media_socket(Some(IpAddr::V4(Ipv4Addr::LOCALHOST)))
            .await
            .expect("bind loopback");
        let local = socket.local_addr().expect("local addr");
        let published =
            session_candidates(&socket, &[], std::time::Duration::from_millis(10)).await;
        assert_eq!(published, dial_candidates(local));
        assert!(published.iter().all(|candidate| candidate.kind == "host"));
    }

    #[tokio::test]
    async fn bind_media_socket_honours_the_configured_ip() {
        let socket = bind_media_socket(Some(IpAddr::V4(Ipv4Addr::LOCALHOST)))
            .await
            .expect("bind loopback");
        let local = socket.local_addr().expect("local addr");
        assert_eq!(local.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_ne!(local.port(), 0, "an ephemeral port is always assigned");

        let wildcard = bind_media_socket(None).await.expect("bind wildcard");
        assert!(wildcard
            .local_addr()
            .expect("wildcard addr")
            .ip()
            .is_unspecified());
    }

    #[test]
    fn media_bridge_url_mirrors_the_ws_scheme() {
        let session = er_core::ids::SessionId::generate();
        let mut config = NodeConfig {
            server_url: "http://127.0.0.1:8080".into(),
            ..NodeConfig::default()
        };
        assert_eq!(
            config.media_bridge_url(session),
            format!("ws://127.0.0.1:8080/api/v1/sessions/{session}/media")
        );
        config.server_url = "https://control.example.com/".into();
        assert_eq!(
            config.media_bridge_url(session),
            format!("wss://control.example.com/api/v1/sessions/{session}/media")
        );
    }

    #[test]
    fn the_web_media_switch_is_on_by_default_and_round_trips() {
        let dir = std::env::temp_dir().join(format!("er-node-web-media-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("web.json");
        std::fs::write(&path, r#"{"email":"a@b.c","password":"p"}"#).expect("write");
        assert!(NodeConfig::load(&path).expect("defaults").web_media);
        std::fs::write(
            &path,
            r#"{"email":"a@b.c","password":"p","web_media":false}"#,
        )
        .expect("write");
        assert!(!NodeConfig::load(&path).expect("explicit off").web_media);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// bind_addr is optional in the file and must never be silently defaulted to
    /// something that changes the socket.
    #[test]
    fn bind_addr_round_trips_through_the_configuration() {
        let dir = std::env::temp_dir().join(format!("er-node-bind-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("bind.json");
        std::fs::write(
            &path,
            r#"{"email":"a@b.c","password":"p","bind_addr":"127.0.0.1"}"#,
        )
        .expect("write");
        let config = NodeConfig::load(&path).expect("config with bind_addr");
        assert_eq!(config.bind_addr, Some(IpAddr::V4(Ipv4Addr::LOCALHOST)));

        let absent = dir.join("absent.json");
        std::fs::write(&absent, r#"{"email":"a@b.c","password":"p"}"#).expect("write");
        assert_eq!(NodeConfig::load(&absent).expect("defaults").bind_addr, None);

        let broken = dir.join("broken.json");
        std::fs::write(
            &broken,
            r#"{"email":"a@b.c","password":"p","bind_addr":"nope"}"#,
        )
        .expect("write");
        assert_eq!(
            NodeConfig::load(&broken).expect_err("bad ip").code,
            ErrorCode::ConfigInvalid
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}
