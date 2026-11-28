//! Binary discovery and interface observation.

use crate::config::{parse_cidr, SidecarConfig, SidecarError};
use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};

/// Environment override honoured before any heuristic.
pub const BINARY_ENV: &str = "EASYREMOTE_EASYTIER_CORE";

/// Candidate file names for the sidecar binary.
pub fn binary_names() -> &'static [&'static str] {
    if cfg!(windows) {
        &["easytier-core.exe", "easytier.exe"]
    } else {
        &["easytier-core", "easytier"]
    }
}

/// Locations that are searched, in order. Returned for error messages so a user
/// can see exactly where we looked.
pub fn search_paths(explicit: Option<&Path>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(path) = explicit {
        out.push(path.display().to_string());
    }
    if let Ok(value) = std::env::var(BINARY_ENV) {
        if !value.trim().is_empty() {
            out.push(value);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in binary_names() {
                out.push(dir.join(name).display().to_string());
                out.push(dir.join("sidecar").join(name).display().to_string());
                out.push(dir.join("..").join("Resources").join(name).display().to_string());
            }
        }
    }
    for dir in ["/usr/local/bin", "/opt/homebrew/bin", "/usr/bin", "/opt/easytier"] {
        for name in binary_names() {
            out.push(Path::new(dir).join(name).display().to_string());
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        for name in binary_names() {
            out.push(
                PathBuf::from(&home)
                    .join(".local/bin")
                    .join(name)
                    .display()
                    .to_string(),
            );
        }
    }
    // The macOS GUI bundle ships a core binary next to the app executable.
    for name in binary_names() {
        out.push(
            Path::new("/Applications/easytier-gui.app/Contents/MacOS")
                .join(name)
                .display()
                .to_string(),
        );
    }
    out
}

/// Find an executable sidecar binary.
pub fn locate_binary(explicit: Option<&Path>) -> Result<PathBuf, SidecarError> {
    if let Some(path) = explicit {
        if is_executable(path) {
            return Ok(path.to_path_buf());
        }
    }
    let candidates = search_paths(explicit);
    for candidate in &candidates {
        let path = PathBuf::from(candidate);
        if is_executable(&path) {
            return Ok(path);
        }
    }
    // Last resort: PATH lookup by name.
    for name in binary_names() {
        if let Some(found) = which(name) {
            return Ok(found);
        }
    }
    Err(SidecarError::BinaryNotFound(candidates))
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Snapshot of the machine's non-loopback IPv4 addresses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InterfaceSnapshot {
    addresses: BTreeSet<Ipv4Addr>,
}

impl InterfaceSnapshot {
    pub fn capture() -> Self {
        let mut addresses = BTreeSet::new();
        if let Ok(interfaces) = if_addrs::get_if_addrs() {
            for iface in interfaces {
                if let IpAddr::V4(v4) = iface.ip() {
                    if !v4.is_loopback() && !v4.is_link_local() && !v4.is_unspecified() {
                        addresses.insert(v4);
                    }
                }
            }
        }
        Self { addresses }
    }

    pub fn addresses(&self) -> &BTreeSet<Ipv4Addr> {
        &self.addresses
    }

    /// Addresses that appeared after this snapshot was taken.
    pub fn added_since(&self, now: &InterfaceSnapshot) -> Vec<Ipv4Addr> {
        now.addresses.difference(&self.addresses).copied().collect()
    }
}

/// Find an interface address inside the configured CIDR.
pub fn network_address_in_cidr(cidr: &str) -> Option<Ipv4Addr> {
    let (network, prefix) = parse_cidr(cidr)?;
    let mask = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix) };
    let snapshot = InterfaceSnapshot::capture();
    snapshot
        .addresses()
        .iter()
        .copied()
        .find(|addr| u32::from(*addr) & mask == network)
}

/// Default probe: look for an address inside the configured CIDR.
pub fn default_probe(config: &SidecarConfig) -> Option<IpAddr> {
    network_address_in_cidr(&config.network_cidr).map(IpAddr::V4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_paths_are_not_empty_and_ordered() {
        let explicit = Path::new("/tmp/custom/easytier-core");
        let paths = search_paths(Some(explicit));
        assert_eq!(paths[0], "/tmp/custom/easytier-core");
        assert!(paths.len() > 3);
    }

    #[test]
    fn missing_binary_reports_every_location() {
        let err = locate_binary(Some(Path::new("/nonexistent/easytier-core"))).unwrap_err();
        match err {
            SidecarError::BinaryNotFound(paths) => {
                assert!(paths.iter().any(|p| p.contains("/nonexistent/easytier-core")));
            }
            other => panic!("unexpected error {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn locates_an_executable_file() {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "er-sidecar-bin-{}",
            er_core::ids::Id128::generate().encode()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("easytier-core");
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(b"#!/bin/sh
exit 0
").unwrap();
        drop(file);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(locate_binary(Some(&path)).unwrap(), path);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn snapshot_detects_new_addresses() {
        let before = InterfaceSnapshot::default();
        let mut after = InterfaceSnapshot::default();
        after.addresses.insert(Ipv4Addr::new(10, 126, 126, 7));
        // added_since(now) reports addresses present in "now" but not in "self".
        assert_eq!(before.added_since(&after), vec![Ipv4Addr::new(10, 126, 126, 7)]);
        assert!(after.added_since(&before).is_empty());
    }

    #[test]
    fn cidr_lookup_is_consistent() {
        // The machine may or may not have an address in this range; the call must
        // never panic and must agree with a manual check.
        let found = network_address_in_cidr("10.126.126.0/24");
        if let Some(addr) = found {
            assert_eq!(&addr.octets()[..3], &[10, 126, 126]);
        }
        assert!(network_address_in_cidr("not-a-cidr").is_none());
    }
}
