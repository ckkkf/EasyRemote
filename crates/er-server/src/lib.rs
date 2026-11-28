//! EasyRemote control plane: authentication, devices, sessions, signalling
//! and the UDP relay.
//!
//! The crate is split so each concern can be tested in isolation:
//! * config / state - startup and dependency wiring
//! * db - idempotent SQLite schema and queries
//! * auth / ticket / pairing - credentials and short-lived proofs
//! * service - the session state machine shared by REST and WebSocket
//! * routes / ws - the HTTP and signalling surfaces
//! * relay - the UDP data plane

pub mod auth;
pub mod config;
pub mod db;
pub mod error;
pub mod hub;
pub mod media_bridge;
pub mod pairing;
pub mod relay;
pub mod routes;
pub mod service;
pub mod state;
pub mod ticket;
pub mod util;
pub mod ws;

pub use config::ServerConfig;
pub use error::{ApiError, ApiResult};
pub use routes::app;
pub use state::AppState;
pub use ticket::{sign_ticket, verify_ticket, SessionTicket};
