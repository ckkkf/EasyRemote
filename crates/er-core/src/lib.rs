//! Core primitives shared by every EasyRemote component.
//!
//! This crate deliberately has no knowledge of networking, media, or UI. It owns:
//! * strongly typed identifiers (module ids)
//! * the unified error-code registry (module error)
//! * configuration model and loading rules (module config)
//! * logging initialisation with secret redaction (module logging)
//! * protocol / product version constants (module version)

pub mod config;
pub mod error;
pub mod ids;
pub mod logging;
pub mod time;
pub mod util;
pub mod version;

pub use error::{EasyRemoteError, ErrorCode, Result};
pub use ids::{DeviceId, SessionId, UserId};
