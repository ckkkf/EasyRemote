//! Shared application state: database, presence hub, relay and config.

use crate::config::ServerConfig;
use crate::db::Db;
use crate::hub::Hub;
use crate::media_bridge::MediaBridge;
use crate::redis::Redis;
use crate::redis_keys;
use crate::relay::{RelayConfig, RelayService};
use crate::util::now_ms;
use er_core::error::EasyRemoteError;
use er_core::ids::{DeviceId, UserId};
use std::sync::Arc;
use std::time::Duration;

/// State cloned into every axum handler and the WebSocket tasks.
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<ServerConfig>,
    pub db: Db,
    pub redis: Redis,
    pub hub: Arc<Hub>,
    /// WebSocket media fallback rooms (browser controllers).
    pub media: Arc<MediaBridge>,
    pub relay: Option<Arc<RelayService>>,
    pub started_at_ms: i64,
}

impl AppState {
    /// 校验配置、连接数据库（并跑迁移）并绑定中继 socket。
    pub async fn new(config: ServerConfig) -> Result<Self, EasyRemoteError> {
        config.validate()?;
        let db = Db::connect(&config.database_url).await?;
        Self::assemble(config, db).await
    }

    /// 测试用：注入已准备好的库（每个测试一个独立 schema）。
    pub async fn with_db(config: ServerConfig, db: Db) -> Result<Self, EasyRemoteError> {
        config.validate()?;
        Self::assemble(config, db).await
    }

    async fn assemble(config: ServerConfig, db: Db) -> Result<Self, EasyRemoteError> {
        let redis = Redis::connect(&config.redis_url).await?;
        // 跨副本信令：本地 hub 负责本副本 socket，Redis pub/sub 负责跨副本。
        let hub = Hub::new().with_fanout(redis.clone());
        // 订阅任务随进程结束而结束（detach）。
        hub.spawn_subscriber(redis.clone());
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
            redis,
            hub: Arc::new(hub),
            media: Arc::new(MediaBridge::new()),
            relay,
            started_at_ms: now_ms(),
        })
    }

    /// 运行期开关：无人值守是否允许（Redis 覆盖配置，P10-T2）。
    ///
    /// 读 Redis 失败时退回配置值——开关是运营便利，不是安全边界（安全边界在策略校验）。
    pub async fn unattended_allowed(&self) -> bool {
        let key = redis_keys::config_switch(&self.config.unattended_switch);
        let observed = self.redis.get(&key).await;
        if let Err(err) = observed.as_ref() {
            tracing::warn!(
                error = %err.message,
                "unattended switch is unreadable; denying unattended sessions"
            );
        }
        resolve_unattended(observed.map_err(|_| ()), self.config.unattended_allowed)
    }

    /// 设置运行期开关。
    pub async fn set_switch(&self, name: &str, enabled: bool) -> er_core::error::Result<()> {
        self.redis
            .set_ex(
                &redis_keys::config_switch(name),
                if enabled { "1" } else { "0" },
                std::time::Duration::from_secs(365 * 24 * 3600),
            )
            .await?;
        Ok(())
    }

    /// 全局在线判定：Redis 是权威视图；Redis 故障时退回本副本视图。
    ///
    /// 宁可把设备显示成离线，也不在缓存不可用时误判为在线。
    pub async fn is_online(&self, device: DeviceId) -> bool {
        let key = redis_keys::presence_device(&device.to_string());
        match self.redis.exists(&key).await {
            Ok(online) => online,
            Err(err) => {
                tracing::warn!(error = %err.message, "presence lookup failed; using the local view");
                self.hub.is_local(device)
            }
        }
    }

    /// 写入或刷新 presence（连接建立、心跳、断开各调用一次）。
    pub async fn mark_presence(&self, device: DeviceId, user: UserId, online: bool) {
        let device_key = redis_keys::presence_device(&device.to_string());
        let user_key = redis_keys::presence_user(&user.to_string());
        if online {
            if let Err(err) = self
                .redis
                .set_ex(&device_key, "1", redis_keys::TTL_PRESENCE)
                .await
            {
                tracing::warn!(error = %err.message, "cannot refresh device presence");
            }
            if let Err(err) = self
                .redis
                .sadd(&user_key, &device.to_string(), redis_keys::TTL_PRESENCE)
                .await
            {
                tracing::warn!(error = %err.message, "cannot refresh user presence set");
            }
        } else {
            let _ = self.redis.del(&device_key).await;
            let _ = self.redis.srem(&user_key, &device.to_string()).await;
        }
    }

    /// 给账号下所有设备发消息：用 Redis presence 集合枚举，覆盖其他副本上的设备。
    pub async fn broadcast_to_user(
        &self,
        user_id: UserId,
        message: &er_proto::control::SignalServerToClient,
        except: Option<DeviceId>,
    ) {
        let key = redis_keys::presence_user(&user_id.to_string());
        let members = match self.redis.smembers(&key).await {
            Ok(members) => members,
            Err(err) => {
                tracing::warn!(error = %err.message, "presence set unavailable; broadcasting locally");
                self.hub
                    .members(user_id)
                    .iter()
                    .map(|device| device.to_string())
                    .collect()
            }
        };
        for raw in members {
            let Ok(device) = raw.parse::<DeviceId>() else {
                continue;
            };
            if Some(device) == except {
                continue;
            }
            self.hub.send(device, message.clone());
        }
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

/// 裁决「现在允不允许无人值守」。
///
/// - 开关有值：以它为准（运维按下的是它，不是配置文件）。
/// - 开关没设过：用配置文件里的默认值。
/// - **读不到（Redis 故障）：一律拒绝**。
///
/// 最后一条是刻意的 fail-closed：这个开关是「一键关掉无人值守」的闸，
/// 如果 Redis 一抖就退回配置默认值（默认是 true），那运维按下开关之后
/// 一次缓存抖动就能把它悄悄打开。宁可让用户多点一次「同意」。
fn resolve_unattended(observed: std::result::Result<Option<String>, ()>, default: bool) -> bool {
    match observed {
        Ok(Some(value)) => value == "1",
        Ok(None) => default,
        Err(()) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> ServerConfig {
        ServerConfig {
            jwt_secret: "state-test-jwt-0123456789".into(),
            ticket_secret: "state-test-ticket-0123456789".into(),
            relay_enabled: false,
            redis_url: std::env::var("ER_TEST_REDIS_URL")
                .unwrap_or_else(|_| "redis://127.0.0.1:56379".to_string()),
            ..ServerConfig::default()
        }
    }

    /// 开关的三态：有值看值、没设过看默认、读不到就拒绝。
    #[test]
    fn unattended_resolution_fails_closed_when_the_switch_is_unreadable() {
        // 有值：以 Redis 为准，压过配置默认。
        assert!(!resolve_unattended(Ok(Some("0".into())), true));
        assert!(resolve_unattended(Ok(Some("1".into())), false));
        // 没设过：用默认。
        assert!(resolve_unattended(Ok(None), true));
        assert!(!resolve_unattended(Ok(None), false));
        // 读不到：无论默认是什么都拒绝。
        assert!(!resolve_unattended(Err(()), true));
        assert!(!resolve_unattended(Err(()), false));
    }

    /// 真实的 Redis 往返：设了开关就以它为准，删掉之后回到默认。
    #[tokio::test]
    async fn the_unattended_switch_round_trips_through_redis() {
        let db = crate::db::Db::for_test().await.unwrap();
        let cfg = ServerConfig {
            unattended_allowed: true,
            ..config()
        };
        let state = AppState::with_db(cfg, db).await.unwrap();
        // 先清掉可能残留的开关。
        let key = redis_keys::config_switch(&state.config.unattended_switch);
        let _ = state.redis.del(&key).await;

        assert!(state.unattended_allowed().await, "default is on");
        state
            .set_switch(&state.config.unattended_switch, false)
            .await
            .unwrap();
        assert!(!state.unattended_allowed().await, "switch turns it off");
        state
            .set_switch(&state.config.unattended_switch, true)
            .await
            .unwrap();
        assert!(state.unattended_allowed().await, "switch turns it back on");
        let _ = state.redis.del(&key).await;
    }

    #[tokio::test]
    async fn state_opens_a_real_database() {
        let db = crate::db::Db::for_test().await.unwrap();
        let state = AppState::with_db(config(), db).await.unwrap();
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
        let db = crate::db::Db::for_test().await.unwrap();
        let state = AppState::with_db(cfg, db).await.unwrap();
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
