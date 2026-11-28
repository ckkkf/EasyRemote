//! Two-device clipboard sync over in-memory backends and real channels.

use er_clipboard::{ClipboardSync, MemoryBackend, SyncConfig};
use er_core::ids::DeviceId;
use er_proto::clipboard::ClipboardUpdate;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

fn fast_config() -> SyncConfig {
    let mut config = SyncConfig::default();
    config.poll_interval = Duration::from_millis(10);
    config.max_backoff = Duration::from_millis(200);
    config
}

async fn wait_for<F: Fn() -> bool>(condition: F, timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        if condition() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    condition()
}

struct Pair {
    a: Arc<ClipboardSync<MemoryBackend>>,
    b: Arc<ClipboardSync<MemoryBackend>>,
    tasks: Vec<JoinHandle<()>>,
}

impl Pair {
    fn start(a: ClipboardSync<MemoryBackend>, b: ClipboardSync<MemoryBackend>) -> Self {
        let a = Arc::new(a);
        let b = Arc::new(b);
        let (a_out_tx, mut a_out_rx) = mpsc::channel::<ClipboardUpdate>(16);
        let (b_out_tx, mut b_out_rx) = mpsc::channel::<ClipboardUpdate>(16);
        let (to_b_tx, to_b_rx) = mpsc::channel::<ClipboardUpdate>(16);
        let (to_a_tx, to_a_rx) = mpsc::channel::<ClipboardUpdate>(16);

        let relay_a = tokio::spawn(async move {
            while let Some(update) = a_out_rx.recv().await {
                if to_b_tx.send(update).await.is_err() {
                    break;
                }
            }
        });
        let relay_b = tokio::spawn(async move {
            while let Some(update) = b_out_rx.recv().await {
                if to_a_tx.send(update).await.is_err() {
                    break;
                }
            }
        });
        let a_run = Arc::clone(&a);
        let b_run = Arc::clone(&b);
        let run_a = tokio::spawn(async move {
            let _ = a_run.run(a_out_tx, to_a_rx).await;
        });
        let run_b = tokio::spawn(async move {
            let _ = b_run.run(b_out_tx, to_b_rx).await;
        });
        Self {
            a,
            b,
            tasks: vec![relay_a, relay_b, run_a, run_b],
        }
    }

    fn stop(&mut self) {
        for task in self.tasks.drain(..) {
            task.abort();
        }
    }
}

impl Drop for Pair {
    fn drop(&mut self) {
        self.stop();
    }
}

fn device_sync(backend: MemoryBackend, permission: bool) -> ClipboardSync<MemoryBackend> {
    let sync = ClipboardSync::new(backend, DeviceId::generate(), fast_config()).expect("sync");
    sync.with_permission(permission)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bidirectional_sync_suppresses_echoes() {
    let backend_a = MemoryBackend::new();
    backend_a.seed("hello from A");
    let mut pair = Pair::start(
        device_sync(backend_a, true),
        device_sync(MemoryBackend::new(), true),
    );

    assert!(
        wait_for(
            || pair.b.backend().contents().as_deref() == Some("hello from A"),
            Duration::from_secs(3)
        )
        .await,
        "B must receive A's text"
    );
    // Give any echo a chance to come back before asserting it did not.
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        pair.b.backend().write_count(),
        1,
        "B wrote the remote text once"
    );
    assert_eq!(
        pair.a.backend().write_count(),
        0,
        "A must never write its own text back"
    );

    // Now the other direction: simulate a local copy on B.
    pair.b.backend().seed("reply from B");
    assert!(
        wait_for(
            || pair.a.backend().contents().as_deref() == Some("reply from B"),
            Duration::from_secs(3)
        )
        .await,
        "A must receive B's text"
    );
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        pair.a.backend().write_count(),
        1,
        "A applied exactly one remote update"
    );
    assert_eq!(
        pair.b.backend().write_count(),
        1,
        "B never wrote the echo back"
    );
    assert_eq!(pair.a.stats().echoes, 0);
    assert_eq!(pair.b.stats().echoes, 0);
    pair.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn write_permission_blocks_incoming_text() {
    let backend_a = MemoryBackend::new();
    backend_a.seed("sensitive");
    let mut pair = Pair::start(
        device_sync(backend_a, true),
        device_sync(MemoryBackend::new(), false),
    );

    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        pair.b.backend().contents(),
        None,
        "denied writes never touch the clipboard"
    );
    assert_eq!(pair.b.backend().write_count(), 0);
    assert_eq!(pair.a.backend().write_count(), 0);

    // Granting permission lets the next change through.
    pair.b.set_permission(true);
    pair.a.backend().seed("after consent");
    assert!(
        wait_for(
            || pair.b.backend().contents().as_deref() == Some("after consent"),
            Duration::from_secs(3)
        )
        .await,
        "B applies updates once permission is granted"
    );
    pair.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disabled_sync_does_not_propagate() {
    let backend_a = MemoryBackend::new();
    backend_a.seed("while disabled");
    let b = device_sync(MemoryBackend::new(), true);
    b.set_enabled(false);
    let mut pair = Pair::start(device_sync(backend_a, true), b);

    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(pair.b.backend().contents(), None);

    // Sync is change-driven, not a state sync: a change missed while disabled
    // is not replayed. A fresh change after re-enabling must flow again.
    pair.b.set_enabled(true);
    pair.a.backend().seed("after re-enable");
    assert!(
        wait_for(
            || pair.b.backend().contents().as_deref() == Some("after re-enable"),
            Duration::from_secs(3)
        )
        .await,
        "re-enabled sync receives new content"
    );
    assert_eq!(pair.b.backend().contents(), Some("after re-enable".into()));
    pair.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversize_local_text_never_leaves_the_device() {
    let backend_a = MemoryBackend::new();
    backend_a.seed(&"z".repeat(256));
    let mut config = fast_config();
    config.max_text_bytes = 64;
    let a = ClipboardSync::new(backend_a, DeviceId::generate(), config).expect("a");
    let mut pair = Pair::start(
        a.with_permission(true),
        device_sync(MemoryBackend::new(), true),
    );

    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        pair.b.backend().contents(),
        None,
        "oversize text is never sent"
    );
    assert_eq!(pair.a.backend().write_count(), 0);
    assert!(
        pair.a.last_error().is_some(),
        "the local poll reports the limit violation"
    );

    // Once the clipboard shrinks, sync recovers.
    pair.a.backend().seed("small");
    assert!(
        wait_for(
            || pair.b.backend().contents().as_deref() == Some("small"),
            Duration::from_secs(3)
        )
        .await,
        "sync recovers after the payload shrinks"
    );
    pair.stop();
}
