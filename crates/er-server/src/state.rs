//! Shared application state: database, presence hub, relay and config.

use crate::config::ServerConfig;
use crate::db::Db;
use crate::hub::Hub;
use crate::media_bridge::MediaBridge;
use crate::relay::{RelayConfig, RelayService};
use crate::util::now_ms;
use er_core::error::EasyRemoteError;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// State cloned into every axum handler and the WebSocket tasks.
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<ServerConfig>,
    pub db: Db,
    pub hub: Arc<Hub>,
    /// WebSocket media fallback rooms (browser controllers).
    pub media: Arc<MediaBridge>,
    pub relay: Option<Arc<RelayService>>,
    pub started_at_ms: i64,
}

impl AppState {
    /// Validate configuration, open the database and bind the relay socket.
    pub async fn new(config: ServerConfig) -> Result<Self, EasyRemoteError> {
        config.validate()?;
        let db = if config.db_path == Path::new(":memory:") {
            Db::open_in_memory()?
        } else {
            Db::open(&config.db_path)?
        };
        let relay = if config.relay_enabled {
            let relay_config = RelayConfig {
                bind: config.relay_addr()?,
                endpoint: config.relay_endpoint.clone().unwrap_or_default(),
                allocation_ttl: Duration::from_secs(config.relay_allocation_ttl),
                cleanup_interval: Duration::from_secs(30),
                max_kbps: config.relay_max_kbps,
            };
            Some(RelayService::bind(relay_config, config.ticket_secret.as_bytes().to_vec()).await?)
        } else {
            None
        };
        Ok(Self {
            config: Arc::new(config),
            db,
            hub: Arc::new(Hub::new()),
            media: Arc::new(MediaBridge::new()),
            relay,
            started_at_ms: now_ms(),
        })
    }

    pub fn uptime_secs(&self) -> u64 {
        let elapsed = now_ms().saturating_sub(self.started_at_ms);
        u64::try_from(elapsed / 1000).unwrap_or(0)
    }

    /// Relay endpoint advertised to clients, when enabled.
    pub fn relay_endpoint(&self) -> Option<String> {
        self.relay
            .as_ref()
            .map(|relay| relay.endpoint().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> ServerConfig {
        ServerConfig {
            db_path: ":memory:".into(),
            jwt_secret: "state-test-jwt-0123456789".into(),
            ticket_secret: "state-test-ticket-0123456789".into(),
            relay_enabled: false,
            ..ServerConfig::default()
        }
    }

    #[tokio::test]
    async fn state_opens_memory_database() {
        let state = AppState::new(config()).await.unwrap();
        state.db.ping().await.unwrap();
        assert_eq!(state.uptime_secs(), 0);
        assert!(state.relay.is_none());
        assert_eq!(state.hub.online_count(), 0);
    }

    #[tokio::test]
    async fn state_binds_relay_when_enabled() {
        let cfg = ServerConfig {
            relay_enabled: true,
            relay_bind: "127.0.0.1:0".into(),
            ..config()
        };
        let state = AppState::new(cfg).await.unwrap();
        let relay = state.relay.as_ref().expect("relay enabled");
        assert!(relay.local_addr().unwrap().ip().is_loopback());
        assert!(state.relay_endpoint().unwrap().starts_with("127.0.0.1:"));
    }

    #[tokio::test]
    async fn invalid_config_is_rejected() {
        let cfg = ServerConfig {
            jwt_secret: "short".into(),
            ..config()
        };
        assert!(AppState::new(cfg).await.is_err());
    }
}
