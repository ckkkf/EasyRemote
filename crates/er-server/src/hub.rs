//! 在线状态与信令扇出。
//!
//! **本地部分**：每个连接一个 unbounded channel，写任务负责 drain；锁只覆盖 map 操作，
//! 从不跨 await 持有。
//!
//! **跨副本部分**（ADR-0011）：发往设备的消息包成 [SignalEnvelope]，发布到
//! `er:signal:device:<id>`；订阅端忽略自己发出的消息，只投递给本地 socket。
//! 这样「设备连在副本 1、消息产生在副本 2」也能送达。
//!
//! presence 的权威视图在 Redis（见 [crate::state::AppState::is_online]）；本结构只负责
//! 「这台副本上有没有这条 socket」。

use crate::redis::Redis;
use crate::redis_keys;
use er_core::ids::{DeviceId, UserId};
use er_proto::control::SignalServerToClient;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

/// 跨副本信令信封。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalEnvelope {
    /// 发出这条消息的副本 id；订阅端据此忽略自己发出的消息，避免重复投递。
    pub origin: String,
    pub device_id: DeviceId,
    pub message: SignalServerToClient,
}

struct ClientEntry {
    user_id: UserId,
    sender: UnboundedSender<SignalServerToClient>,
    /// 这次注册的代号。注销时用它判断「要删的是不是自己那一条」。
    generation: u64,
}

#[derive(Default)]
struct HubInner {
    clients: HashMap<DeviceId, ClientEntry>,
}

/// Registration result for a fresh WebSocket.
pub struct ClientRegistration {
    /// 本次注册的代号；注销时回传，防止旧连接的清理把新连接踢掉。
    pub generation: u64,
    pub receiver: UnboundedReceiver<SignalServerToClient>,
    /// True when an older socket for the same device was kicked.
    pub replaced: bool,
}

/// 本副本的连接表 + 跨副本发布通道。
#[derive(Clone)]
pub struct Hub {
    inner: Arc<Mutex<HubInner>>,
    /// 有值时启用跨副本扇出。
    outbound: Option<UnboundedSender<SignalEnvelope>>,
    replica: Arc<String>,
    /// 注册代号计数器：只用于区分同一设备的新旧连接。
    next_generation: Arc<std::sync::atomic::AtomicU64>,
}

impl Default for Hub {
    fn default() -> Self {
        Self::new()
    }
}

impl Hub {
    /// 单机模式（没有 Redis 时也能跑，测试与本地开发用）。
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(HubInner::default())),
            outbound: None,
            replica: Arc::new(format!("replica-{}", crate::util::random_token("r", 8))),
            next_generation: Arc::new(std::sync::atomic::AtomicU64::new(1)),
        }
    }

    /// 本副本 id（写进信封，订阅端据此去重）。
    pub fn replica_id(&self) -> &str {
        &self.replica
    }

    /// 启用跨副本扇出：后台任务把本地产生的信封发布到 Redis。
    pub fn with_fanout(self, redis: Redis) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel::<SignalEnvelope>();
        tokio::spawn(async move {
            while let Some(envelope) = rx.recv().await {
                let channel = redis_keys::signal_device(&envelope.device_id.to_string());
                match serde_json::to_string(&envelope) {
                    Ok(payload) => {
                        if let Err(err) = redis.publish(&channel, &payload).await {
                            tracing::warn!(error = %err.message, "signal fan-out publish failed");
                        }
                    }
                    Err(err) => tracing::error!(error = %err, "cannot encode signal envelope"),
                }
            }
        });
        Self {
            outbound: Some(tx),
            ..self
        }
    }

    /// 订阅其他副本发出的信令，并投递给本副本的 socket。
    ///
    /// 订阅端必须用独立连接（pub/sub 模式不能复用多路复用连接），因此这里自己开一条。
    pub fn spawn_subscriber(&self, redis: Redis) -> tokio::task::JoinHandle<()> {
        let hub = self.clone();
        tokio::spawn(async move {
            let mut pubsub = match redis.pubsub().await {
                Ok(pubsub) => pubsub,
                Err(err) => {
                    tracing::error!(error = %err.message, "cannot open the signal subscription");
                    return;
                }
            };
            if let Err(err) = pubsub
                .psubscribe(crate::redis_keys::SIGNAL_DEVICE_PATTERN)
                .await
            {
                tracing::error!(error = %err, "cannot subscribe to signal channels");
                return;
            }
            use futures_util::StreamExt;
            let mut stream = pubsub.on_message();
            while let Some(message) = stream.next().await {
                let payload: String = match message.get_payload() {
                    Ok(payload) => payload,
                    Err(err) => {
                        tracing::debug!(error = %err, "ignoring non-string signal payload");
                        continue;
                    }
                };
                match serde_json::from_str::<SignalEnvelope>(&payload) {
                    Ok(envelope) if envelope.origin != *hub.replica => {
                        hub.deliver_local(envelope.device_id, envelope.message);
                    }
                    // 自己发出的消息：本地已经投递过，跳过。
                    Ok(_) => {}
                    Err(err) => tracing::debug!(error = %err, "ignoring malformed signal envelope"),
                }
            }
        })
    }

    /// Register a device socket, kicking any previous connection.
    pub fn register(&self, device_id: DeviceId, user_id: UserId) -> ClientRegistration {
        let (sender, receiver) = mpsc::unbounded_channel();
        let mut replaced = false;
        let generation = self.next_generation.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut inner) = self.inner.lock() {
            if let Some(previous) = inner.clients.remove(&device_id) {
                replaced = true;
                let _ = previous.sender.send(SignalServerToClient::Kicked {
                    reason: "signed in from another connection".to_string(),
                });
            }
            inner.clients.insert(
                device_id,
                ClientEntry {
                    user_id,
                    sender,
                    generation,
                },
            );
        }
        ClientRegistration {
            receiver,
            replaced,
            generation,
        }
    }

    /// 无条件注销（踢设备、撤权、管理端操作走这条）。
    pub fn unregister(&self, device_id: DeviceId) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.clients.remove(&device_id);
        }
    }

    /// 只注销「自己那一次注册」。
    ///
    /// 为什么需要它：设备重连时旧 socket 会被 Kicked，但旧 socket 的清理是**异步**的。
    /// 如果清理无条件按 device_id 删，就会把刚注册的新连接一起删掉——
    /// 表现是「重连之后收不到任何信令」。所以清理时必须带上代号比对。
    pub fn unregister_generation(&self, device_id: DeviceId, generation: u64) -> bool {
        let Ok(mut inner) = self.inner.lock() else {
            return false;
        };
        let matches = inner
            .clients
            .get(&device_id)
            .is_some_and(|entry| entry.generation == generation);
        if matches {
            inner.clients.remove(&device_id);
        }
        matches
    }

    /// 本副本上有没有这台设备的 socket（不代表全局在线，全局看 Redis）。
    pub fn is_local(&self, device_id: DeviceId) -> bool {
        self.inner
            .lock()
            .map(|inner| inner.clients.contains_key(&device_id))
            .unwrap_or(false)
    }

    /// 只投递给本副本的 socket；返回是否投递成功。
    pub fn deliver_local(&self, device_id: DeviceId, message: SignalServerToClient) -> bool {
        let sender = self.inner.lock().ok().and_then(|inner| {
            inner
                .clients
                .get(&device_id)
                .map(|entry| entry.sender.clone())
        });
        match sender {
            Some(sender) => sender.send(message).is_ok(),
            None => false,
        }
    }

    /// 发往一台设备：先投本地，再广播给其他副本。
    pub fn send(&self, device_id: DeviceId, message: SignalServerToClient) -> bool {
        let delivered = self.deliver_local(device_id, message.clone());
        if let Some(outbound) = &self.outbound {
            let envelope = SignalEnvelope {
                origin: (*self.replica).clone(),
                device_id,
                message,
            };
            if outbound.send(envelope).is_err() {
                tracing::warn!("signal fan-out channel closed");
            }
        }
        delivered
    }

    /// 本副本上该账号的在线设备。
    pub fn members(&self, user_id: UserId) -> Vec<DeviceId> {
        match self.inner.lock() {
            Ok(inner) => inner
                .clients
                .iter()
                .filter(|(_, entry)| entry.user_id == user_id)
                .map(|(device, _)| *device)
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    /// 本副本的连接数（诊断与测试用）。
    pub fn online_count(&self) -> usize {
        self.inner
            .lock()
            .map(|inner| inner.clients.len())
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn presence() -> SignalServerToClient {
        SignalServerToClient::Presence {
            device_id: DeviceId::generate(),
            online: true,
            last_seen_ms: 1,
        }
    }

    #[test]
    fn registration_and_offline_send() {
        let hub = Hub::new();
        let device = DeviceId::generate();
        let user = UserId::generate();
        let mut registration = hub.register(device, user);
        assert!(hub.is_local(device));
        assert_eq!(hub.online_count(), 1);
        assert!(hub.send(device, presence()));
        assert!(registration.receiver.try_recv().is_ok());
        hub.unregister(device);
        assert!(!hub.is_local(device));
        assert!(!hub.send(device, presence()));
    }

    /// 旧 socket 的清理是异步的：它按 device_id 无条件删会**把刚重连的新连接删掉**。
    /// 这条用例钉住「按代号注销」这个修法。
    #[test]
    fn a_stale_teardown_must_not_drop_the_new_socket() {
        let hub = Hub::new();
        let device = DeviceId::generate();
        let user = UserId::generate();
        let first = hub.register(device, user);
        let second = hub.register(device, user);
        assert!(
            second.replaced,
            "the second registration must replace the first"
        );
        assert_eq!(hub.online_count(), 1);

        // 旧连接迟到的清理：代号对不上，什么都不该发生。
        assert!(
            !hub.unregister_generation(device, first.generation),
            "a stale generation must not remove anything"
        );
        assert!(
            hub.is_local(device),
            "the new socket must still be registered"
        );
        assert!(hub.deliver_local(device, presence()));

        // 新连接自己的清理才有效。
        assert!(hub.unregister_generation(device, second.generation));
        assert!(!hub.is_local(device));
        assert_eq!(hub.online_count(), 0);
    }

    #[test]
    fn re_register_kicks_previous_socket() {
        let hub = Hub::new();
        let device = DeviceId::generate();
        let user = UserId::generate();
        let mut first = hub.register(device, user);
        let second = hub.register(device, user);
        assert!(second.replaced);
        match first.receiver.try_recv() {
            Ok(SignalServerToClient::Kicked { reason }) => assert!(reason.contains("another")),
            other => panic!("expected kicked, got {other:?}"),
        }
        assert_eq!(hub.online_count(), 1);
    }

    #[test]
    fn members_are_scoped_to_the_user() {
        let hub = Hub::new();
        let user = UserId::generate();
        let a = DeviceId::generate();
        let b = DeviceId::generate();
        let stranger = DeviceId::generate();
        let _ra = hub.register(a, user);
        let _rb = hub.register(b, user);
        let _rs = hub.register(stranger, UserId::generate());
        assert_eq!(hub.members(user).len(), 2);
        assert!(!hub.members(user).contains(&stranger));
    }

    #[test]
    fn envelope_round_trips_for_fanout() {
        let envelope = SignalEnvelope {
            origin: "replica-a".into(),
            device_id: DeviceId::generate(),
            message: presence(),
        };
        let json = serde_json::to_string(&envelope).expect("encode");
        let back: SignalEnvelope = serde_json::from_str(&json).expect("decode");
        assert_eq!(back.origin, "replica-a");
        assert_eq!(back.device_id, envelope.device_id);
    }
}
