//! Embedded EasyTier mesh networking.
//!
//! EasyTier is vendored under third_party/EasyTier and linked into this crate
//! through its own FFI layer (run_network_instance), so the network is part of
//! the EasyRemote build: no separate easytier-core binary, no user
//! configuration, no external process to supervise.
//!
//! The network identity is derived from the account, so every device of one
//! account joins the same virtual network without the user typing a name or a
//! secret.

use er_core::error::{EasyRemoteError, ErrorCode, Result};
use std::ffi::{CStr, CString};
use std::os::raw::c_char;

pub mod config;
pub mod reaper;

pub use config::{MeshConfig, MeshError};

/// Error text EasyTier recorded for the last failed call on this thread.
fn last_error() -> String {
    let mut out: *const c_char = std::ptr::null();
    unsafe {
        easytier_ffi::get_error_msg(&mut out);
        if out.is_null() {
            return String::new();
        }
        let text = CStr::from_ptr(out).to_string_lossy().into_owned();
        easytier_ffi::free_string(out);
        text
    }
}

fn to_cstring(value: &str) -> Result<CString> {
    CString::new(value).map_err(|_| {
        EasyRemoteError::new(ErrorCode::ConfigInvalid, "mesh config contains a NUL byte")
    })
}

/// Parse and validate a config with EasyTier's own parser.
pub fn validate(config: &MeshConfig) -> Result<()> {
    let toml = config.to_toml();
    let c = to_cstring(&toml)?;
    let rc = unsafe { easytier_ffi::parse_config(c.as_ptr()) };
    if rc == 0 {
        Ok(())
    } else {
        Err(EasyRemoteError::new(
            ErrorCode::ConfigInvalid,
            "EasyTier rejected the mesh configuration",
        )
        .with_detail(last_error()))
    }
}

/// Start one instance in this process.
pub fn start(config: &MeshConfig) -> Result<()> {
    validate(config)?;
    let toml = config.to_toml();
    let c = to_cstring(&toml)?;
    let rc = unsafe { easytier_ffi::run_network_instance(c.as_ptr()) };
    if rc == 0 {
        tracing::info!(instance = %config.instance_name, network = %config.network_name, "mesh network started");
        Ok(())
    } else {
        Err(EasyRemoteError::new(
            ErrorCode::NetNoCandidatePair,
            "EasyTier could not start the mesh network",
        )
        .with_detail(last_error()))
    }
}

/// Stop an instance started by start().
pub fn stop(instance_name: &str) -> Result<()> {
    let c = to_cstring(instance_name)?;
    // The C ABI takes an array of names plus a count.
    let names = [c.as_ptr()];
    let rc = unsafe { easytier_ffi::delete_network_instance(names.as_ptr(), names.len()) };
    if rc == 0 {
        Ok(())
    } else {
        Err(EasyRemoteError::new(
            ErrorCode::NetNoCandidatePair,
            "EasyTier could not stop the mesh network",
        )
        .with_detail(last_error()))
    }
}

/// Addresses currently assigned inside the mesh CIDR.
pub fn mesh_addresses(cidr: &str) -> Vec<std::net::IpAddr> {
    let Some((network, prefix)) = config::parse_cidr(cidr) else {
        return Vec::new();
    };
    let mask = if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix)
    };
    let mut out = Vec::new();
    if let Ok(interfaces) = if_addrs::get_if_addrs() {
        for iface in interfaces {
            if let std::net::IpAddr::V4(v4) = iface.ip() {
                if u32::from(v4) & mask == network {
                    out.push(std::net::IpAddr::V4(v4));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 含 NUL 字节的配置会被 C 侧**静默截断**——这是 CString 的经典坑。
    /// 必须在进 FFI 之前拒掉，而不是让 EasyTier 收到半个配置。
    #[test]
    fn a_config_with_a_nul_byte_is_rejected_before_ffi() {
        let err =
            to_cstring("name = \"er-abc\"\0injected = true").expect_err("NUL must be rejected");
        assert_eq!(err.code, ErrorCode::ConfigInvalid);
        // 正常字符串照过。
        assert!(to_cstring("name = \"er-abc\"").is_ok());
    }

    /// 畸形 CIDR 返回空列表，不能 panic（这个值来自账号记录，不是常量）。
    #[test]
    fn malformed_cidrs_yield_no_addresses() {
        for cidr in [
            "",
            "not-a-cidr",
            "10.144.0.0",
            "10.144.0.0/33",
            "10.144.0.0/abc",
        ] {
            assert!(
                mesh_addresses(cidr).is_empty(),
                "cidr {cidr:?} must yield no addresses"
            );
        }
    }

    /// 网段不匹配时返回空；匹配不到任何接口也只是空列表，不是错误。
    #[test]
    fn a_cidr_that_matches_nothing_is_empty() {
        // 192.0.2.0/24 是 TEST-NET-1，本机不该有。
        assert!(mesh_addresses("192.0.2.0/24").is_empty());
    }

    /// 全零掩码匹配所有 IPv4 接口：至少要能返回，且全是 IPv4。
    #[test]
    fn a_zero_prefix_matches_every_ipv4_interface() {
        let addresses = mesh_addresses("0.0.0.0/0");
        for address in &addresses {
            assert!(
                matches!(address, std::net::IpAddr::V4(_)),
                "mesh_addresses must only return IPv4"
            );
        }
    }
}
