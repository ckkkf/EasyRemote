//! Version and protocol constants.

/// Wire protocol version spoken on control and media channels.
pub const PROTOCOL_VERSION: u16 = 1;

/// Oldest peer protocol version we still accept.
pub const MIN_SUPPORTED_PROTOCOL: u16 = 1;

/// Product version from Cargo metadata.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// User agent sent to the control plane.
pub fn user_agent(platform: &str) -> String {
    format!("EasyRemote/{APP_VERSION} ({platform}; protocol={PROTOCOL_VERSION})")
}

/// Whether a peer speaking version is compatible.
pub fn is_compatible(peer: u16) -> bool {
    peer >= MIN_SUPPORTED_PROTOCOL && peer <= PROTOCOL_VERSION
}

/// Compile-time platform tag, e.g. macos-aarch64.
pub fn platform_tag() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compatibility_window() {
        assert!(is_compatible(PROTOCOL_VERSION));
        assert!(!is_compatible(0));
        assert!(!is_compatible(PROTOCOL_VERSION + 1));
    }

    #[test]
    fn platform_tag_is_not_empty() {
        assert!(platform_tag().contains('-'));
        assert!(user_agent(&platform_tag()).starts_with("EasyRemote/"));
    }
}
