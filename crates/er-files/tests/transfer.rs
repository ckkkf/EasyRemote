//! End-to-end file transfer tests on real files and a real duplex pipe.

mod common;

use common::*;
use er_core::error::ErrorCode;
use er_core::ids::TransferId;
use er_files::journal::{part_file_name, Journal};
use er_files::{run_receiver, run_sender, FileReceiver, FileSender, TransferEvent};
use er_proto::file::{ChunkHeader, ConflictPolicy, FileMessage, FileOffer};
use er_proto::Frame;
use std::path::Path;
use std::time::Duration;
use tokio::sync::mpsc;

async fn full_transfer(size: usize, seed: u64) {
    let dir = TempDir::new("full");
    let src = dir.join("source.bin");
    let data = payload(size, seed);
    write_file(&src, &data).await;

    let dst_root = dir.join("recv");
    let sender = FileSender::open(&src, sender_config())
        .await
        .expect("open sender");
    let expected_sha = sender.sha256().to_string();
    let receiver = FileReceiver::new(receiver_config(&dst_root))
        .await
        .expect("receiver");

    let report = run_pair(sender, receiver).await;
    let outcome = report.outcome.expect("transfer must succeed");
    report
        .receiver_result
        .expect("receiver session must end cleanly");

    assert_eq!(outcome.bytes, size as u64);
    assert_eq!(outcome.sha256, expected_sha);
    assert_eq!(outcome.resumed_from, 0);
    assert!(!outcome.skipped);

    let destination = outcome.destination.expect("receiver reports a path");
    // The receiver works on its canonical root (macOS /var -> /private/var).
    let canonical_root = tokio::fs::canonicalize(&dst_root)
        .await
        .expect("canonical receive root");
    assert!(
        destination.starts_with(&canonical_root),
        "published below the receive root: {destination:?}"
    );
    let stored = read_file(&destination).await;
    assert_eq!(stored.len(), size);
    assert_eq!(sha256_hex(&stored), expected_sha);

    assert!(report
        .sender_events
        .iter()
        .any(|e| matches!(e, TransferEvent::Completed { .. })));
    assert!(report
        .receiver_events
        .iter()
        .any(|e| matches!(e, TransferEvent::Completed { .. })));

    let mut last_progress = 0u64;
    for event in &report.sender_events {
        if let TransferEvent::Progress {
            transferred, total, ..
        } = event
        {
            assert!(*transferred >= last_progress, "progress must be monotonic");
            assert_eq!(*total, size as u64);
            last_progress = *transferred;
        }
    }
    assert_eq!(last_progress, size as u64);

    // No working state survives a successful transfer.
    assert!(dir_is_empty(&dst_root.join(".er-files/tmp")).await);
    assert!(dir_is_empty(&dst_root.join(".er-files/journal")).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transfers_one_megabyte_on_disk() {
    full_transfer(1024 * 1024, 0x1111).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transfers_eight_megabytes_on_disk() {
    full_transfer(8 * 1024 * 1024, 0x2222).await;
}

struct CutOutcome {
    journal: Journal,
    journal_path: std::path::PathBuf,
    part: std::path::PathBuf,
    transfer_id: TransferId,
}

/// Run a transfer until \`cut_after\` payload bytes crossed the pipe, then close
/// the receiver's input as if the peer vanished.
async fn run_until_cut(src: &Path, dst_root: &Path, cut_after: u64) -> CutOutcome {
    let transfer_id = TransferId::generate();
    let mut s_cfg = sender_config();
    s_cfg.chunk_size = 64 * 1024;
    s_cfg.progress_interval = 64 * 1024;
    let sender = FileSender::open_with_id(src, s_cfg, transfer_id)
        .await
        .expect("sender");

    let mut r_cfg = receiver_config(dst_root);
    r_cfg.journal_interval = 64 * 1024;
    r_cfg.progress_interval = 64 * 1024;
    let receiver = FileReceiver::new(r_cfg).await.expect("receiver");
    let journal_path = receiver.journals().path_for(transfer_id);
    let part = dst_root
        .join(".er-files/tmp")
        .join(part_file_name(transfer_id));

    let (proxy_tx, mut proxy_rx) = mpsc::channel::<Frame>(8);
    let (to_receiver_tx, to_receiver_rx) = mpsc::channel::<Frame>(8);
    let (from_receiver_tx, from_receiver_rx) = mpsc::channel::<Frame>(64);
    let (sender_ev_tx, _sender_ev_rx) = mpsc::channel(128);
    let (receiver_ev_tx, _receiver_ev_rx) = mpsc::channel(128);

    let proxy = tokio::spawn(async move {
        let mut forwarded = 0u64;
        while let Some(frame) = proxy_rx.recv().await {
            if let Ok((_, body)) = ChunkHeader::decode(frame.payload.clone()) {
                forwarded += body.len() as u64;
            }
            if to_receiver_tx.send(frame).await.is_err() {
                break;
            }
            if forwarded >= cut_after {
                break;
            }
        }
        // Dropping to_receiver_tx closes the receiver's input: the peer is gone.
    });

    let sender_task = tokio::spawn(run_sender(sender, from_receiver_rx, proxy_tx, sender_ev_tx));
    let receiver_task = tokio::spawn(run_receiver(
        receiver,
        to_receiver_rx,
        from_receiver_tx,
        receiver_ev_tx,
    ));

    let sender_result = tokio::time::timeout(Duration::from_secs(30), sender_task)
        .await
        .expect("sender timed out")
        .expect("sender join");
    let err = sender_result.expect_err("a cut transfer must not report success");
    assert!(
        err.code == ErrorCode::FileTransferAborted
            || err.code == ErrorCode::FileTransferTimeout
            || err.code == ErrorCode::Cancelled,
        "unexpected sender error: {err}"
    );
    tokio::time::timeout(Duration::from_secs(30), receiver_task)
        .await
        .expect("receiver timed out")
        .expect("receiver join")
        .expect("receiver session ends cleanly");
    proxy.await.expect("proxy join");

    let raw = tokio::fs::read_to_string(&journal_path)
        .await
        .expect("journal must survive the disconnect");
    let journal: Journal = serde_json::from_str(&raw).expect("journal json");
    assert!(journal.offset > 0, "journal must record durable progress");
    let part_len = tokio::fs::metadata(&part)
        .await
        .expect("partial file kept")
        .len();
    assert_eq!(part_len, journal.offset, "partial file matches the journal");
    CutOutcome {
        journal,
        journal_path,
        part,
        transfer_id,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resumes_from_the_journal_after_disconnect() {
    let dir = TempDir::new("resume");
    let size = 2 * 1024 * 1024;
    let data = payload(size, 0x3333);
    let src = dir.join("resume.bin");
    write_file(&src, &data).await;
    let dst_root = dir.join("recv");

    let cut = run_until_cut(&src, &dst_root, 700 * 1024).await;
    assert!(cut.journal.offset < size as u64, "cut must be mid-transfer");
    assert!(cut.journal.verify_partial(&cut.part).await.expect("verify"));
    assert!(cut.journal_path.exists());

    // A fresh process: new receiver instance, new sender instance, same id.
    let receiver = FileReceiver::new(receiver_config(&dst_root))
        .await
        .expect("receiver");
    let sender = FileSender::open_with_id(&src, sender_config(), cut.transfer_id)
        .await
        .expect("sender");
    let report = run_pair(sender, receiver).await;
    let outcome = report.outcome.expect("resume must finish");
    report.receiver_result.expect("receiver ok");

    assert_eq!(
        outcome.resumed_from, cut.journal.offset,
        "resumed at the durable offset"
    );
    assert!(!outcome.skipped);
    let stored = read_file(outcome.destination.as_ref().expect("path")).await;
    assert_eq!(stored, data);
    assert!(dir_is_empty(&dst_root.join(".er-files/tmp")).await);
    assert!(dir_is_empty(&dst_root.join(".er-files/journal")).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn corrupt_partial_file_restarts_from_zero() {
    let dir = TempDir::new("corrupt");
    let size = 1024 * 1024;
    let data = payload(size, 0x4444);
    let src = dir.join("corrupt.bin");
    write_file(&src, &data).await;
    let dst_root = dir.join("recv");

    let cut = run_until_cut(&src, &dst_root, 400 * 1024).await;

    // Flip one byte inside the journalled prefix: the digest protection must
    // notice and refuse to splice a corrupted start onto good bytes.
    let mut bytes = tokio::fs::read(&cut.part).await.expect("read part");
    bytes[10] ^= 0xff;
    tokio::fs::write(&cut.part, &bytes)
        .await
        .expect("corrupt part");

    let receiver = FileReceiver::new(receiver_config(&dst_root))
        .await
        .expect("receiver");
    let sender = FileSender::open_with_id(&src, sender_config(), cut.transfer_id)
        .await
        .expect("sender");
    let report = run_pair(sender, receiver).await;
    let outcome = report.outcome.expect("transfer must still finish");
    assert_eq!(
        outcome.resumed_from, 0,
        "corrupt prefix restarts the transfer"
    );
    let stored = read_file(outcome.destination.as_ref().expect("path")).await;
    assert_eq!(stored, data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn digest_mismatch_quarantines_evidence() {
    let dir = TempDir::new("mismatch");
    let data = payload(300_000, 0x5555);
    let dst_root = dir.join("recv");
    let receiver = FileReceiver::new(receiver_config(&dst_root))
        .await
        .expect("receiver");
    let mut peer = ManualPeer::new(receiver).await;

    let id = TransferId::generate();
    let wrong_digest = "0".repeat(64);
    let offer: FileOffer = offer_for(
        id,
        "tampered.bin",
        data.len() as u64,
        &wrong_digest,
        ConflictPolicy::Rename,
    );
    peer.send(&FileMessage::Offer(offer)).await;
    match peer.next().await {
        FileMessage::Accept(accept) => {
            assert_eq!(accept.start_offset, 0);
            assert_eq!(accept.chunk_size, 64 * 1024);
        }
        other => panic!("expected accept, got {other:?}"),
    }

    let chunk = 64 * 1024usize;
    let mut offset = 0usize;
    while offset < data.len() {
        let end = (offset + chunk).min(data.len());
        let frame = chunk_frame(id, offset as u64, end == data.len(), &data[offset..end]);
        peer.send_raw(frame).await;
        offset = end;
    }

    let mut saw_hash_error = false;
    for _ in 0..8 {
        match peer.next().await {
            FileMessage::Progress { .. } => continue,
            FileMessage::Error { code, message, .. } => {
                assert_eq!(code, 6007, "expected ER-6007, got {code} ({message})");
                saw_hash_error = true;
                break;
            }
            other => panic!("unexpected message {other:?}"),
        }
    }
    assert!(saw_hash_error, "receiver must report the digest mismatch");

    let (session, events) = peer.finish().await;
    session.expect("session ends cleanly");
    assert!(events.iter().any(|event| matches!(
        event,
        TransferEvent::Failed {
            code: ErrorCode::FileHashMismatch,
            ..
        }
    )));

    // Evidence survived, nothing was published, working state is gone.
    let quarantine = dst_root.join(".er-files/quarantine");
    let mut entries = tokio::fs::read_dir(&quarantine)
        .await
        .expect("quarantine dir");
    let mut kept = 0usize;
    while let Some(entry) = entries.next_entry().await.expect("iterate") {
        kept += 1;
        assert_eq!(
            entry.metadata().await.expect("meta").len(),
            data.len() as u64
        );
    }
    assert_eq!(kept, 1, "exactly one quarantined file");
    assert!(tokio::fs::metadata(dst_root.join("tampered.bin"))
        .await
        .is_err());
    assert!(dir_is_empty(&dst_root.join(".er-files/tmp")).await);
    assert!(dir_is_empty(&dst_root.join(".er-files/journal")).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_discards_partial_state() {
    let dir = TempDir::new("cancel");
    let size = 4 * 1024 * 1024;
    let data = payload(size, 0x6666);
    let src = dir.join("cancel.bin");
    write_file(&src, &data).await;
    let dst_root = dir.join("recv");

    let mut s_cfg = sender_config();
    s_cfg.chunk_size = 64 * 1024;
    s_cfg.progress_interval = 128 * 1024;
    // Throttle so the test can reliably cancel mid-flight.
    s_cfg.rate_limit_bps = Some(256 * 1024);
    let sender = FileSender::open(&src, s_cfg).await.expect("sender");
    let id = sender.transfer_id();
    let cancel = sender.cancel_token();

    let mut r_cfg = receiver_config(&dst_root);
    r_cfg.progress_interval = 128 * 1024;
    let receiver = FileReceiver::new(r_cfg).await.expect("receiver");
    let journal_path = receiver.journals().path_for(id);

    let (s2r_tx, s2r_rx) = mpsc::channel(4);
    let (r2s_tx, r2s_rx) = mpsc::channel(64);
    let (s_ev_tx, mut s_ev_rx) = mpsc::channel(64);
    let (r_ev_tx, mut r_ev_rx) = mpsc::channel(64);

    let sender_task = tokio::spawn(run_sender(sender, r2s_rx, s2r_tx, s_ev_tx));
    let receiver_task = tokio::spawn(run_receiver(receiver, s2r_rx, r2s_tx, r_ev_tx));

    loop {
        match tokio::time::timeout(Duration::from_secs(15), s_ev_rx.recv())
            .await
            .expect("waiting for progress")
        {
            Some(TransferEvent::Progress { transferred, .. }) if transferred > 0 => break,
            Some(_) => continue,
            None => panic!("sender finished before it could be cancelled"),
        }
    }
    cancel.cancel();

    let err = tokio::time::timeout(Duration::from_secs(20), sender_task)
        .await
        .expect("sender timed out")
        .expect("sender join")
        .expect_err("cancelled transfer must fail");
    assert_eq!(err.code, ErrorCode::Cancelled);

    tokio::time::timeout(Duration::from_secs(20), receiver_task)
        .await
        .expect("receiver timed out")
        .expect("receiver join")
        .expect("receiver ok");

    let mut received = Vec::new();
    while let Ok(event) = r_ev_rx.try_recv() {
        received.push(event);
    }
    assert!(
        received
            .iter()
            .any(|e| matches!(e, TransferEvent::Cancelled { .. })),
        "receiver must report the cancel: {received:?}"
    );
    assert!(!journal_path.exists(), "journal removed after cancel");
    assert!(
        dir_is_empty(&dst_root.join(".er-files/tmp")).await,
        "partial file removed after cancel"
    );
    assert!(tokio::fs::metadata(dst_root.join("cancel.bin"))
        .await
        .is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_concurrent_transfers_complete() {
    let dir = TempDir::new("concurrent");
    let dst_root = dir.join("recv");
    let receiver = FileReceiver::new(receiver_config(&dst_root))
        .await
        .expect("receiver");
    assert_eq!(receiver.active_transfers(), 0);

    let mut handles = Vec::new();
    for index in 0..2u64 {
        let data = payload(512 * 1024, 0x7000 + index);
        let src = dir.join(&format!("file-{index}.bin"));
        write_file(&src, &data).await;
        let sender = FileSender::open(&src, sender_config())
            .await
            .expect("sender");
        let task = tokio::spawn(run_pair(sender, receiver.clone()));
        handles.push((data, task));
    }

    for (data, handle) in handles {
        let report = handle.await.expect("join");
        let outcome = report.outcome.expect("concurrent transfer");
        report.receiver_result.expect("receiver ok");
        let stored = read_file(outcome.destination.as_ref().expect("path")).await;
        assert_eq!(stored, data);
    }
    assert_eq!(receiver.active_transfers(), 0);
    assert!(dir_is_empty(&dst_root.join(".er-files/tmp")).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sender_gives_up_when_the_offer_is_never_answered() {
    let dir = TempDir::new("offertimeout");
    let src = dir.join("quiet.bin");
    write_file(&src, &payload(128 * 1024, 0x8888)).await;

    let mut config = sender_config();
    config.ack_timeout = Duration::from_millis(80);
    config.max_retries = 2;
    let sender = FileSender::open(&src, config).await.expect("sender");

    let (_in_tx, inbound) = mpsc::channel::<Frame>(8);
    let (out_tx, _out_rx) = mpsc::channel::<Frame>(8);
    let (ev_tx, ev_rx) = mpsc::channel(32);

    let result = tokio::time::timeout(Duration::from_secs(5), sender.run(inbound, out_tx, ev_tx))
        .await
        .expect("sender must not hang");
    let err = result.expect_err("no receiver means no success");
    assert_eq!(err.code, ErrorCode::FileTransferTimeout);

    let events = drain(ev_rx).await;
    assert!(events.iter().any(|event| matches!(
        event,
        TransferEvent::Failed {
            code: ErrorCode::FileTransferTimeout,
            retryable: true,
            ..
        }
    )));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn receiver_times_out_on_a_stalled_stream() {
    let dir = TempDir::new("stall");
    let data = payload(1024 * 1024, 0x9999);
    let dst_root = dir.join("recv");
    let mut config = receiver_config(&dst_root);
    config.idle_timeout = Duration::from_millis(150);
    let receiver = FileReceiver::new(config).await.expect("receiver");
    let mut peer = ManualPeer::new(receiver).await;

    let id = TransferId::generate();
    let digest = sha256_hex(&data);
    let offer = offer_for(
        id,
        "stalled.bin",
        data.len() as u64,
        &digest,
        ConflictPolicy::Rename,
    );
    peer.send(&FileMessage::Offer(offer)).await;
    match peer.next().await {
        FileMessage::Accept(accept) => assert_eq!(accept.start_offset, 0),
        other => panic!("expected accept, got {other:?}"),
    }

    peer.send_raw(chunk_frame(id, 0, false, &data[..64 * 1024]))
        .await;
    // Wait past the idle timeout so the receiver fails the transfer before the
    // peer channel is closed.
    tokio::time::sleep(Duration::from_millis(400)).await;

    let (session, events) = peer.finish().await;
    session.expect("receiver session ends cleanly");
    assert!(events.iter().any(|event| matches!(
        event,
        TransferEvent::Failed {
            code: ErrorCode::FileTransferTimeout,
            ..
        }
    )));

    // Journal survives an idle timeout so the transfer can resume.
    let journal_path = dst_root
        .join(".er-files/journal")
        .join(format!("{}.json", id.as_id128().encode()));
    let raw = tokio::fs::read_to_string(&journal_path)
        .await
        .expect("journal kept");
    let journal: Journal = serde_json::from_str(&raw).expect("journal json");
    assert_eq!(journal.offset, 64 * 1024);
    assert!(tokio::fs::metadata(dst_root.join("stalled.bin"))
        .await
        .is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transfers_an_empty_file() {
    let dir = TempDir::new("empty");
    let src = dir.join("empty.txt");
    write_file(&src, b"").await;
    let dst_root = dir.join("recv");

    let sender = FileSender::open(&src, sender_config())
        .await
        .expect("sender");
    let receiver = FileReceiver::new(receiver_config(&dst_root))
        .await
        .expect("receiver");
    let report = run_pair(sender, receiver).await;
    let outcome = report.outcome.expect("empty transfer");
    report.receiver_result.expect("receiver ok");

    assert_eq!(outcome.bytes, 0);
    assert_eq!(outcome.sha256, sha256_hex(b""));
    let destination = outcome.destination.expect("path");
    assert_eq!(read_file(&destination).await, Vec::<u8>::new());
    assert!(dir_is_empty(&dst_root.join(".er-files/tmp")).await);
    assert!(dir_is_empty(&dst_root.join(".er-files/journal")).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failure_can_drop_partial_state_when_retention_is_off() {
    let dir = TempDir::new("no-retention");
    let data = payload(512 * 1024, 0xabcd);
    let dst_root = dir.join("recv");
    let mut config = receiver_config(&dst_root);
    config.idle_timeout = Duration::from_millis(150);
    config.keep_partial_on_error = false;
    let receiver = FileReceiver::new(config).await.expect("receiver");
    let mut peer = ManualPeer::new(receiver).await;

    let id = TransferId::generate();
    let offer = offer_for(
        id,
        "transient.bin",
        data.len() as u64,
        &sha256_hex(&data),
        ConflictPolicy::Rename,
    );
    peer.send(&FileMessage::Offer(offer)).await;
    let _ = peer.next().await;
    peer.send_raw(chunk_frame(id, 0, false, &data[..64 * 1024]))
        .await;
    tokio::time::sleep(Duration::from_millis(400)).await;

    let (session, events) = peer.finish().await;
    session.expect("receiver ok");
    assert!(events.iter().any(|event| matches!(
        event,
        TransferEvent::Failed {
            code: ErrorCode::FileTransferTimeout,
            ..
        }
    )));
    assert!(
        dir_is_empty(&dst_root.join(".er-files/tmp")).await,
        "partial file dropped when retention is disabled"
    );
    assert!(dir_is_empty(&dst_root.join(".er-files/journal")).await);
}
