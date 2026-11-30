//! Mesh configuration, rendered in EasyTier's own TOML dialect.

use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MeshError {
    #[error("network name must not be empty")]
    EmptyNetworkName,
    #[error("network secret must be at least 8 characters")]
    WeakSecret,
    #[error("invalid CIDR: {0}")]
    BadCidr(String),
}

/// One EasyTier instance as EasyRemote wants it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MeshConfig {
    /// Unique per process, e.g. "easyremote".
    pub instance_name: String,
    /// Shown by EasyTier in its peer list.
    pub hostname: String,
    /// Network name, derived from the account so all its devices share one.
    pub network_name: String,
    /// Network secret, derived from the account.
    pub network_secret: String,
    /// Rendezvous peers.
    pub peers: Vec<String>,
    /// Fixed virtual address; None means DHCP.
    pub ipv4: Option<Ipv4Addr>,
    /// Listeners; empty leaves EasyTier's defaults.
    pub listeners: Vec<String>,
    /// Skip TUN creation (tests and port-forward-only setups).
    pub no_tun: bool,
    /// CIDR used to recognise our mesh addresses.
    pub network_cidr: String,
}

impl Default for MeshConfig {
    fn default() -> Self {
        Self {
            instance_name: "easyremote".to_string(),
            hostname: String::new(),
            network_name: "easyremote".to_string(),
            network_secret: String::new(),
            peers: vec!["tcp://public.easytier.cn:11010".to_string()],
            ipv4: None,
            listeners: Vec::new(),
            no_tun: false,
            network_cidr: "10.144.144.0/24".to_string(),
        }
    }
}

impl MeshConfig {
    /// 用**服务端签发**的网络身份构造配置（P5-T3）。
    ///
    /// 服务端是唯一权威：网名、密钥、网段、peers 全部来自 bootstrap 响应，
    /// 客户端不再自己派生——否则密钥轮换（P5-T2）永远追不上。
    pub fn from_server(
        network_name: impl Into<String>,
        network_secret: impl Into<String>,
        network_cidr: impl Into<String>,
        peers: Vec<String>,
        ipv4: Option<Ipv4Addr>,
        hostname: impl Into<String>,
    ) -> Self {
        Self {
            network_name: network_name.into(),
            network_secret: network_secret.into(),
            network_cidr: network_cidr.into(),
            peers,
            ipv4,
            hostname: hostname.into(),
            ..Default::default()
        }
    }

    /// 从账号 id 派生网络身份——**仅用于离线自检/单机测试**（P5-T3 降级）。
    ///
    /// 产品路径必须用 [MeshConfig::from_server]：派生出来的密钥无法被服务端轮换，
    /// 也无法参与 ACL 撤销。
    pub fn for_account(account_id: &str, hostname: impl Into<String>) -> Self {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(b"easyremote/mesh/");
        hasher.update(account_id.as_bytes());
        let digest = hasher.finalize();
        let mut name = String::from("er-");
        for byte in &digest[..8] {
            name.push_str(&format!("{:02x}", byte));
        }
        let mut secret = String::new();
        for byte in &digest[8..24] {
            secret.push_str(&format!("{:02x}", byte));
        }
        Self {
            network_name: name,
            network_secret: secret,
            hostname: hostname.into(),
            ..Default::default()
        }
    }

    pub fn validate(&self) -> Result<(), MeshError> {
        if self.network_name.trim().is_empty() {
            return Err(MeshError::EmptyNetworkName);
        }
        if self.network_secret.len() < 8 {
            return Err(MeshError::WeakSecret);
        }
        if parse_cidr(&self.network_cidr).is_none() {
            return Err(MeshError::BadCidr(self.network_cidr.clone()));
        }
        Ok(())
    }

    /// Render EasyTier's TOML.
    pub fn to_toml(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("instance_name = \"{}\"\n", self.instance_name));
        if !self.hostname.is_empty() {
            out.push_str(&format!("hostname = \"{}\"\n", self.hostname));
        }
        match self.ipv4 {
            Some(ip) => out.push_str(&format!("ipv4 = \"{}\"\n", ip)),
            None => out.push_str("dhcp = true\n"),
        }
        if !self.listeners.is_empty() {
            let list: Vec<String> = self
                .listeners
                .iter()
                .map(|l| format!("\"{}\"", l))
                .collect();
            out.push_str(&format!("listeners = [{}]\n", list.join(", ")));
        }
        out.push_str("\n[network_identity]\n");
        out.push_str(&format!("network_name = \"{}\"\n", self.network_name));
        out.push_str(&format!("network_secret = \"{}\"\n", self.network_secret));
        for peer in &self.peers {
            out.push_str(&format!("\n[[peer]]\nuri = \"{}\"\n", peer));
        }
        out.push_str("\n[flags]\n");
        out.push_str(&format!("no_tun = {}\n", self.no_tun));
        out
    }
}

/// Parse a dotted-quad CIDR into (network, prefix length).
pub fn parse_cidr(value: &str) -> Option<(u32, u8)> {
    let (addr, prefix) = value.split_once('/')?;
    let prefix: u8 = prefix.parse().ok()?;
    if prefix > 32 {
        return None;
    }
    let octets: Vec<u8> = addr
        .split('.')
        .map(|p| p.parse::<u8>().ok())
        .collect::<Option<Vec<u8>>>()?;
    if octets.len() != 4 {
        return None;
    }
    let raw = u32::from_be_bytes([octets[0], octets[1], octets[2], octets[3]]);
    let mask = if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix)
    };
    Some((raw & mask, prefix))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_identity_is_stable_and_distinct() {
        let a = MeshConfig::for_account("usr_1", "mac");
        let b = MeshConfig::for_account("usr_1", "win");
        let c = MeshConfig::for_account("usr_2", "mac");
        assert_eq!(a.network_name, b.network_name, "same account, same network");
        assert_eq!(a.network_secret, b.network_secret);
        assert_ne!(
            a.network_name, c.network_name,
            "different account, different network"
        );
        assert!(a.network_name.starts_with("er-"));
        assert_eq!(a.network_name.len(), 19);
        assert_eq!(a.network_secret.len(), 32);
    }

    #[test]
    fn toml_has_the_sections_easytier_expects() {
        let mut cfg = MeshConfig::for_account("usr_x", "host");
        cfg.ipv4 = Some("10.144.144.7".parse().unwrap());
        let toml = cfg.to_toml();
        assert!(toml.contains("instance_name = \"easyremote\""));
        assert!(toml.contains("ipv4 = \"10.144.144.7\""));
        assert!(toml.contains("[network_identity]"));
        assert!(toml.contains("[[peer]]"));
        assert!(toml.contains("[flags]"));
        assert!(
            !toml.contains("dhcp = true"),
            "a fixed address replaces dhcp"
        );
    }

    #[test]
    fn dhcp_when_no_address_is_given() {
        let cfg = MeshConfig::for_account("usr_y", "host");
        assert!(cfg.to_toml().contains("dhcp = true"));
    }

    #[test]
    fn validation_rejects_bad_values() {
        let mut cfg = MeshConfig::for_account("usr", "host");
        cfg.network_name = "  ".into();
        assert_eq!(cfg.validate(), Err(MeshError::EmptyNetworkName));
        let mut cfg = MeshConfig::for_account("usr", "host");
        cfg.network_secret = "short".into();
        assert_eq!(cfg.validate(), Err(MeshError::WeakSecret));
        let mut cfg = MeshConfig::for_account("usr", "host");
        cfg.network_cidr = "nope".into();
        assert!(matches!(cfg.validate(), Err(MeshError::BadCidr(_))));
    }

    #[test]
    fn cidr_parsing() {
        assert_eq!(parse_cidr("10.144.144.0/24"), Some((0x0A90_9000, 24)));
        assert!(parse_cidr("10.0.0.0/33").is_none());
        assert!(parse_cidr("x").is_none());
    }

    /// The real EasyTier parser must accept what we generate: this is the test
    /// that proves the integration is wired to their code, not to our guess.
    #[test]
    fn easytier_accepts_our_configuration() {
        let mut cfg = MeshConfig::for_account("usr_integration", "test-host");
        cfg.no_tun = true;
        let result = crate::validate(&cfg);
        assert!(result.is_ok(), "EasyTier rejected our config: {result:?}");
    }
}
