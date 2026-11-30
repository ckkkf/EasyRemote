//! Optional virtual network bring-up for a node.
//!
//! The node joins its account's EasyTier network **in-process** (`er-mesh`):
//! no external `easytier-core` binary, no user-visible network settings, no
//! child process to supervise. A failure here is **not** fatal — the direct path
//! and the control-plane relay still work, so the daemon logs the reason and
//! keeps running.

use er_mesh::{self, MeshConfig};
use std::net::IpAddr;

/// Outcome of the bring-up attempt, reported by the daemon and by `doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkBoot {
    /// Networking is not configured; the node relies on direct paths.
    Disabled,
    /// The node joined the mesh and got this address.
    Ready { ipv4: IpAddr },
    /// The attempt failed; the node keeps running without a virtual network.
    Unavailable { reason: String },
}

impl NetworkBoot {
    pub fn address(&self) -> Option<IpAddr> {
        match self {
            NetworkBoot::Ready { ipv4 } => Some(*ipv4),
            _ => None,
        }
    }

    pub fn summary(&self) -> String {
        match self {
            NetworkBoot::Disabled => "virtual network: disabled".to_string(),
            NetworkBoot::Ready { ipv4 } => format!("virtual network: joined at {ipv4}"),
            NetworkBoot::Unavailable { reason } => {
                format!("virtual network: unavailable ({reason})")
            }
        }
    }
}

/// Join the mesh when enabled, translating any error into a reportable state.
///
/// EasyTier runs inside this process, so there is no handle to hand back: the
/// instance lives until the process exits.
pub fn start_if_enabled(enabled: bool, config: &MeshConfig) -> NetworkBoot {
    if !enabled {
        return NetworkBoot::Disabled;
    }
    if let Err(err) = config.validate() {
        return NetworkBoot::Unavailable {
            reason: err.to_string(),
        };
    }
    if let Err(err) = er_mesh::start(config) {
        return NetworkBoot::Unavailable {
            reason: err.to_string(),
        };
    }
    match er_mesh::mesh_addresses(&config.network_cidr)
        .into_iter()
        .find(|addr| addr.is_ipv4())
    {
        Some(ipv4) => NetworkBoot::Ready { ipv4 },
        None => NetworkBoot::Unavailable {
            reason: "EasyTier started but no mesh address appeared".to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_reports_disabled() {
        let boot = start_if_enabled(false, &MeshConfig::for_account("usr_1", "test"));
        assert_eq!(boot, NetworkBoot::Disabled);
        assert_eq!(boot.address(), None);
        assert_eq!(boot.summary(), "virtual network: disabled");
    }

    #[test]
    fn ready_reports_the_address() {
        let ip: IpAddr = "10.144.144.5".parse().unwrap();
        let boot = NetworkBoot::Ready { ipv4: ip };
        assert_eq!(boot.address(), Some(ip));
        assert!(boot.summary().contains("joined at 10.144.144.5"));
    }

    #[test]
    fn invalid_configuration_is_reported_not_fatal() {
        let mut config = MeshConfig::for_account("usr_2", "test");
        config.network_secret = "short".to_string();
        let boot = start_if_enabled(true, &config);
        match boot {
            NetworkBoot::Unavailable { reason } => {
                assert!(reason.contains("secret"), "reason: {reason}");
            }
            other => panic!("expected Unavailable, got {other:?}"),
        }
    }
}
