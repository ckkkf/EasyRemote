//! Sidecar configuration and command line construction.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;

/// Errors raised by the sidecar manager.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SidecarError {
    #[error("easytier-core binary not found; looked in {0:?}")]
    BinaryNotFound(Vec<String>),
    #[error("sidecar is already running (pid {0})")]
    AlreadyRunning(u32),
    #[error("sidecar failed to start: {0}")]
    SpawnFailed(String),
    #[error("sidecar did not create a network interface within {0:?}")]
    StartupTimeout(Duration),
    #[error("sidecar exited unexpectedly with status {0}")]
    ExitedEarly(String),
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),
}

/// How the sidecar should be launched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SidecarConfig {
    /// Explicit binary path; `None` means "discover".
    pub binary: Option<PathBuf>,
    /// Network name shared by all devices of one account/team.
    pub network_name: String,
    /// Network secret. Must match on every device.
    pub network_secret: String,
    /// Rendezvous peers, e.g. `tcp://public.easytier.cn:11010`.
    pub peers: Vec<String>,
    /// Requested virtual IPv4. `None` lets EasyTier pick one (DHCP).
    pub ipv4: Option<String>,
    /// Local RPC portal for the CLI, bound to loopback.
    pub rpc_port: u16,
    /// How long to wait for the virtual interface to appear.
    pub startup_timeout_ms: u64,
    /// Listener endpoints. Empty means "let EasyTier use its defaults"
    /// (tcp/udp 11010), which conflicts with an EasyTier GUI that is already
    /// running; a bundled deployment should pick its own ports.
    pub listeners: Vec<String>,
    /// Extra arguments appended verbatim (advanced users only).
    pub extra_args: Vec<String>,
    /// CIDR used to recognise an already running EasyTier network.
    pub network_cidr: String,
    /// Reuse an existing network instead of starting a second one.
    pub reuse_existing: bool,
}

impl Default for SidecarConfig {
    fn default() -> Self {
        Self {
            binary: None,
            network_name: "easyremote".to_string(),
            network_secret: String::new(),
            peers: vec!["tcp://public.easytier.cn:11010".to_string()],
            ipv4: None,
            rpc_port: 15_888,
            startup_timeout_ms: 15_000,
            listeners: vec!["tcp://0.0.0.0:11020".to_string(), "udp://0.0.0.0:11020".to_string()],
            extra_args: Vec::new(),
            network_cidr: "10.126.126.0/24".to_string(),
            reuse_existing: true,
        }
    }
}

impl SidecarConfig {
    pub fn startup_timeout(&self) -> Duration {
        Duration::from_millis(self.startup_timeout_ms.max(1_000))
    }

    /// Reject configurations that cannot work, before spawning anything.
    pub fn validate(&self) -> Result<(), SidecarError> {
        if self.network_name.trim().is_empty() {
            return Err(SidecarError::InvalidConfig("network_name is empty".into()));
        }
        if self.network_secret.len() < 8 {
            return Err(SidecarError::InvalidConfig(
                "network_secret must be at least 8 characters".into(),
            ));
        }
        if self.peers.is_empty() && self.ipv4.is_none() {
            return Err(SidecarError::InvalidConfig(
                "need at least one peer or a fixed ipv4".into(),
            ));
        }
        if let Some(ip) = &self.ipv4 {
            if ip.parse::<std::net::Ipv4Addr>().is_err() {
                return Err(SidecarError::InvalidConfig(format!("ipv4 {ip} is not valid")));
            }
        }
        if parse_cidr(&self.network_cidr).is_none() {
            return Err(SidecarError::InvalidConfig(format!(
                "network_cidr {} is not valid",
                self.network_cidr
            )));
        }
        Ok(())
    }

    /// Build the argv for `easytier-core`.
    pub fn arguments(&self) -> Vec<String> {
        let mut args = vec![
            "--network-name".to_string(),
            self.network_name.clone(),
            "--network-secret".to_string(),
            self.network_secret.clone(),
        ];
        for peer in &self.peers {
            args.push("-p".to_string());
            args.push(peer.clone());
        }
        if let Some(ip) = &self.ipv4 {
            args.push("--ipv4".to_string());
            args.push(ip.clone());
        } else {
            args.push("--dhcp".to_string());
        }
        for listener in &self.listeners {
            args.push("--listeners".to_string());
            args.push(listener.clone());
        }
        args.push("--rpc-portal".to_string());
        args.push(format!("127.0.0.1:{}", self.rpc_port));
        args.extend(self.extra_args.iter().cloned());
        args
    }

    /// Parse "a.b.c.d/len" into (network, prefix length).
    pub fn cidr(&self) -> Option<(u32, u8)> {
        parse_cidr(&self.network_cidr)
    }
}

/// Parse a dotted-quad CIDR into (network address as u32, prefix length).
pub fn parse_cidr(value: &str) -> Option<(u32, u8)> {
    let (addr, prefix) = value.split_once('/')?;
    let prefix: u8 = prefix.parse().ok()?;
    if prefix > 32 {
        return None;
    }
    let octets: Vec<u8> = addr
        .split('.')
        .map(|part| part.parse::<u8>().ok())
        .collect::<Option<Vec<u8>>>()?;
    if octets.len() != 4 {
        return None;
    }
    let raw = u32::from_be_bytes([octets[0], octets[1], octets[2], octets[3]]);
    let mask = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix) };
    Some((raw & mask, prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> SidecarConfig {
        SidecarConfig {
            network_secret: "correct-horse-battery".to_string(),
            ipv4: Some("10.126.126.9".to_string()),
            peers: vec!["tcp://public.easytier.cn:11010".to_string()],
            ..Default::default()
        }
    }

    #[test]
    fn defaults_are_valid_once_a_secret_is_set() {
        let mut cfg = SidecarConfig::default();
        assert!(cfg.validate().is_err(), "empty secret must be rejected");
        cfg.network_secret = "12345678".into();
        cfg.validate().unwrap();
    }

    #[test]
    fn rejects_bad_values() {
        let mut cfg = config();
        cfg.network_name = "  ".into();
        assert!(matches!(cfg.validate(), Err(SidecarError::InvalidConfig(_))));

        let mut cfg = config();
        cfg.ipv4 = Some("10.0.0.999".into());
        assert!(cfg.validate().is_err());

        let mut cfg = config();
        cfg.network_cidr = "not-a-cidr".into();
        assert!(cfg.validate().is_err());

        let mut cfg = config();
        cfg.peers.clear();
        cfg.ipv4 = None;
        assert!(cfg.validate().is_err(), "no peer and no fixed ip is not viable");
    }

    #[test]
    fn arguments_include_identity_and_peers() {
        let cfg = config();
        let args = cfg.arguments();
        assert!(args.windows(2).any(|w| w[0] == "--network-name" && w[1] == "easyremote"));
        assert!(args.windows(2).any(|w| w[0] == "--network-secret"));
        assert!(args.windows(2).any(|w| w[0] == "-p"));
        assert!(args.windows(2).any(|w| w[0] == "--ipv4" && w[1] == "10.126.126.9"));
        assert!(args.windows(2).any(|w| w[0] == "--rpc-portal" && w[1] == "127.0.0.1:15888"));
        // The bundled sidecar must not fight the EasyTier GUI over port 11010.
        let listeners: Vec<&String> = args
            .windows(2)
            .filter(|w| w[0] == "--listeners")
            .map(|w| &w[1])
            .collect();
        assert_eq!(listeners.len(), 2);
        assert!(listeners.iter().all(|l| l.contains(":11020")));
        assert!(!args.contains(&"--dhcp".to_string()));
    }

    #[test]
    fn dhcp_mode_when_no_fixed_ip() {
        let mut cfg = config();
        cfg.ipv4 = None;
        let args = cfg.arguments();
        assert!(args.contains(&"--dhcp".to_string()));
        assert!(!args.contains(&"--ipv4".to_string()));
    }

    #[test]
    fn extra_args_are_appended_last() {
        let mut cfg = config();
        cfg.extra_args = vec!["--mtu".into(), "1380".into()];
        let args = cfg.arguments();
        assert_eq!(args[args.len() - 2], "--mtu");
        assert_eq!(args[args.len() - 1], "1380");
    }

    #[test]
    fn cidr_parsing() {
        assert_eq!(parse_cidr("10.126.126.0/24"), Some((0x0A7E_7E00, 24)));
        assert_eq!(parse_cidr("192.168.1.5/32"), Some((0xC0A8_0105, 32)));
        assert_eq!(parse_cidr("0.0.0.0/0"), Some((0, 0)));
        assert!(parse_cidr("10.0.0.0/33").is_none());
        assert!(parse_cidr("10.0.0/24").is_none());
        assert!(parse_cidr("nonsense").is_none());
    }
}
