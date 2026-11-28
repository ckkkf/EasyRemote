//! Bundled EasyTier sidecar management.
//!
//! EasyRemote ships (or discovers) an `easytier-core` binary and runs it as a
//! child process so that peers can reach each other across NAT without the user
//! configuring anything. The user never sees EasyTier: no window, no config
//! file, no manual network name.
//!
//! Two modes are supported:
//! * **managed** - we start and supervise the child process ourselves;
//! * **external** - an EasyTier network is already up on this machine (for
//!   example the user installed the GUI), so we reuse its address instead of
//!   fighting over the same virtual IP.
//!
//! The module is deliberately conservative: it never touches host networking
//! configuration, it only runs a child process and observes the interfaces that
//! appear.

pub mod config;
pub mod discovery;
pub mod process;

pub use config::{SidecarConfig, SidecarError};
pub use discovery::{locate_binary, network_address_in_cidr, InterfaceSnapshot};
pub use process::{EasyTierSidecar, SidecarState};
