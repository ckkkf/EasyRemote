//! Optional network bring-up for a node.
//!
//! When `sidecar_enabled` is set the daemon starts the bundled EasyTier core so
//! two machines on different NATs can reach each other without the user
//! installing or configuring anything. A failure here is **not** fatal: the
//! direct path and the control-plane relay still work, so the daemon logs the
//! reason and continues.

use er_sidecar::{EasyTierSidecar, SidecarConfig, SidecarState};
use std::net::IpAddr;

/// Outcome of the bring-up attempt, reported by the daemon and by `doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkBoot {
    /// The sidecar is not configured; the node relies on direct paths.
    Disabled,
    /// A network is available at this address.
    Ready { ipv4: IpAddr, adopted: bool },
    /// The attempt failed; the node keeps running without a virtual network.
    Unavailable { reason: String },
}

impl NetworkBoot {
    pub fn address(&self) -> Option<IpAddr> {
        match self {
            NetworkBoot::Ready { ipv4, .. } => Some(*ipv4),
            _ => None,
        }
    }

    pub fn summary(&self) -> String {
        match self {
            NetworkBoot::Disabled => "virtual network: disabled".to_string(),
            NetworkBoot::Ready { ipv4, adopted: true } => {
                format!("virtual network: adopted existing network at {ipv4}")
            }
            NetworkBoot::Ready { ipv4, adopted: false } => {
                format!("virtual network: started sidecar at {ipv4}")
            }
            NetworkBoot::Unavailable { reason } => format!("virtual network: unavailable ({reason})"),
        }
    }
}

/// Start the sidecar when enabled, translating any error into a reportable state.
pub async fn bring_up(sidecar: &mut EasyTierSidecar) -> NetworkBoot {
    match sidecar.start().await {
        Ok(ipv4) => {
            let adopted = matches!(sidecar.state(), SidecarState::External { .. });
            NetworkBoot::Ready { ipv4, adopted }
        }
        Err(err) => NetworkBoot::Unavailable { reason: err.to_string() },
    }
}

/// Start a sidecar from configuration when `enabled` is true.
pub async fn start_if_enabled(
    enabled: bool,
    config: &SidecarConfig,
) -> (Option<EasyTierSidecar>, NetworkBoot) {
    if !enabled {
        return (None, NetworkBoot::Disabled);
    }
    let mut sidecar = EasyTierSidecar::new(config.clone());
    let boot = bring_up(&mut sidecar).await;
    match boot {
        NetworkBoot::Ready { .. } => (Some(sidecar), boot),
        _ => {
            // Nothing to supervise; make sure no half-started child survives.
            let _ = sidecar.stop().await;
            (None, boot)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use er_sidecar::process::Probe;
    use std::sync::Arc;

    fn config() -> SidecarConfig {
        SidecarConfig {
            network_secret: "network-secret-1234".to_string(),
            reuse_existing: false,
            binary: Some(std::path::PathBuf::from("/nonexistent/easytier-core")),
            ..Default::default()
        }
    }

    #[test]
    fn disabled_reports_disabled() {
        assert_eq!(NetworkBoot::Disabled.summary(), "virtual network: disabled");
        assert_eq!(NetworkBoot::Disabled.address(), None);
    }

    #[test]
    fn ready_reports_the_address_and_origin() {
        let ip: IpAddr = "10.126.126.5".parse().unwrap();
        let started = NetworkBoot::Ready { ipv4: ip, adopted: false };
        let adopted = NetworkBoot::Ready { ipv4: ip, adopted: true };
        assert_eq!(started.address(), Some(ip));
        assert!(started.summary().contains("started sidecar"));
        assert!(adopted.summary().contains("adopted existing"));
    }

    #[tokio::test]
    async fn missing_binary_is_reported_not_fatal() {
        let (handle, boot) = start_if_enabled(false, &config()).await;
        assert!(handle.is_none());
        assert_eq!(boot, NetworkBoot::Disabled);

        let (handle, boot) = start_if_enabled(true, &config()).await;
        assert!(handle.is_none(), "a failed start must not hand back a child");
        match boot {
            NetworkBoot::Unavailable { reason } => {
                assert!(reason.contains("easytier-core"), "reason: {reason}");
            }
            other => panic!("expected Unavailable, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn adopts_a_probed_network() {
        let ip: IpAddr = "10.126.126.2".parse().unwrap();
        let probe: Probe = Arc::new(move |_: &SidecarConfig| Some(ip));
        let mut sidecar = EasyTierSidecar::with_probe(
            SidecarConfig { network_secret: "network-secret-1234".into(), ..Default::default() },
            probe,
        );
        let boot = bring_up(&mut sidecar).await;
        assert_eq!(boot, NetworkBoot::Ready { ipv4: ip, adopted: true });
        sidecar.stop().await.unwrap();
    }
}
