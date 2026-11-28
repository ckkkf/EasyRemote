//! In-memory presence and signalling fan-out.
//!
//! Each connected device owns an unbounded channel; the WebSocket writer task
//! drains it. Locks are held only for map operations, never across await
//! points.

use er_core::ids::{DeviceId, UserId};
use er_proto::control::SignalServerToClient;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

struct ClientEntry {
    user_id: UserId,
    sender: UnboundedSender<SignalServerToClient>,
}

#[derive(Default)]
struct HubInner {
    clients: HashMap<DeviceId, ClientEntry>,
}

/// Registration result for a fresh WebSocket.
pub struct ClientRegistration {
    pub receiver: UnboundedReceiver<SignalServerToClient>,
    /// True when an older socket for the same device was kicked.
    pub replaced: bool,
}

/// Presence registry shared by HTTP handlers and WebSocket sessions.
#[derive(Clone, Default)]
pub struct Hub {
    inner: Arc<Mutex<HubInner>>,
}

impl Hub {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a device socket, kicking any previous connection.
    pub fn register(&self, device_id: DeviceId, user_id: UserId) -> ClientRegistration {
        let (sender, receiver) = mpsc::unbounded_channel();
        let mut replaced = false;
        if let Ok(mut inner) = self.inner.lock() {
            if let Some(previous) = inner.clients.remove(&device_id) {
                replaced = true;
                let _ = previous.sender.send(SignalServerToClient::Kicked {
                    reason: "signed in from another connection".to_string(),
                });
            }
            inner
                .clients
                .insert(device_id, ClientEntry { user_id, sender });
        }
        ClientRegistration { receiver, replaced }
    }

    pub fn unregister(&self, device_id: DeviceId) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.clients.remove(&device_id);
        }
    }

    pub fn is_online(&self, device_id: DeviceId) -> bool {
        self.inner
            .lock()
            .map(|inner| inner.clients.contains_key(&device_id))
            .unwrap_or(false)
    }

    /// Send to one device; returns false when it is offline.
    pub fn send(&self, device_id: DeviceId, message: SignalServerToClient) -> bool {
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

    /// Send to every online device of a user, optionally skipping one.
    pub fn broadcast(
        &self,
        user_id: UserId,
        message: &SignalServerToClient,
        except: Option<DeviceId>,
    ) -> usize {
        let senders: Vec<UnboundedSender<SignalServerToClient>> = match self.inner.lock() {
            Ok(inner) => inner
                .clients
                .iter()
                .filter(|(device, entry)| entry.user_id == user_id && Some(**device) != except)
                .map(|(_, entry)| entry.sender.clone())
                .collect(),
            Err(_) => return 0,
        };
        senders
            .iter()
            .filter(|sender| sender.send(message.clone()).is_ok())
            .count()
    }

    /// Devices of a user that currently hold a socket.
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
    use er_proto::control::SignalServerToClient;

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
        assert!(hub.is_online(device));
        assert_eq!(hub.online_count(), 1);
        assert!(hub.send(device, presence()));
        assert!(registration.receiver.try_recv().is_ok());
        hub.unregister(device);
        assert!(!hub.is_online(device));
        assert!(!hub.send(device, presence()));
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
    fn broadcast_respects_user_and_exception() {
        let hub = Hub::new();
        let user = UserId::generate();
        let a = DeviceId::generate();
        let b = DeviceId::generate();
        let stranger = DeviceId::generate();
        let mut ra = hub.register(a, user);
        let mut rb = hub.register(b, user);
        let mut rs = hub.register(stranger, UserId::generate());
        let sent = hub.broadcast(user, &presence(), Some(a));
        assert_eq!(sent, 1);
        assert!(ra.receiver.try_recv().is_err());
        assert!(rb.receiver.try_recv().is_ok());
        assert!(rs.receiver.try_recv().is_err());
        assert_eq!(hub.members(user).len(), 2);
    }
}
