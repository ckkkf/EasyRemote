//! Receiver-side security and conflict-policy tests.

mod common;

use common::*;
use er_core::error::ErrorCode;
use er_core::ids::TransferId;
use er_files::{FileReceiver, FileSender, TransferEvent};
use er_proto::file::{ConflictPolicy, FileMessage, FileOffer};
use std::time::Duration;
use tokio::sync::mpsc;

async fn expect_reject(peer: &mut ManualPeer, offer: FileOffer, expected: u16) {
    peer.send(&FileMessage::Offer(offer)).await;
    match peer.next().await {
        FileMessage::Reject { code, .. } => assert_eq!(code, expected),
        other => panic!("expected reject {expected}, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejects_traversal_absolutes_and_device_names() {
    let dir = TempDir::new("traversal");
    let outside = dir.join("outside");
    tokio::fs::create_dir_all(&outside).await.expect("outside");
    let dst_root = dir.join("recv");
    let receiver = FileReceiver::new(receiver_config(&dst_root))
        .await
        .expect("receiver");
    let mut peer = ManualPeer::new(receiver).await;

    let digest = "a".repeat(64);
    let cases: [(&str, Option<&str>); 12] = [
        ("../evil.txt", None),
        ("..", None),
        ("/etc/passwd", None),
        ("C:\\Windows\\win.ini", None),
        ("a/b.txt", None),
        ("CON.txt", None),
        ("nul", None),
        ("bad\0name", None),
        ("..\\..\\evil", None),
        ("normal.txt", Some("../../etc")),
        ("normal.txt", Some("/absolute")),
        ("normal.txt", Some("C:\\abs")),
    ];
    for (name, relative) in cases {
        let mut offer = offer_for(
            TransferId::generate(),
            name,
            4,
            &digest,
            ConflictPolicy::Rename,
        );
        offer.relative_dir = relative.map(str::to_string);
        expect_reject(&mut peer, offer, 6004).await;
    }

    let (session, events) = peer.finish().await;
    session.expect("receiver survives rejected offers");
    assert!(events.iter().all(|event| matches!(
        event,
        TransferEvent::Failed {
            code: ErrorCode::FilePathInvalid,
            ..
        }
    )));
    assert_eq!(events.len(), cases.len());
    assert!(
        dir_is_empty(&outside).await,
        "nothing escaped the receive root"
    );
    assert!(dir_is_empty(&dst_root.join(".er-files/tmp")).await);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejects_symlink_components_and_symlink_destinations() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new("symlink");
    let outside = dir.join("outside");
    tokio::fs::create_dir_all(&outside).await.expect("outside");
    let dst_root = dir.join("recv");
    tokio::fs::create_dir_all(&dst_root)
        .await
        .expect("recv root");
    symlink(&outside, dst_root.join("escape")).expect("dir symlink");
    symlink(outside.join("secret.txt"), dst_root.join("link.txt")).expect("file symlink");

    let receiver = FileReceiver::new(receiver_config(&dst_root))
        .await
        .expect("receiver");
    let mut peer = ManualPeer::new(receiver).await;
    let digest = "b".repeat(64);

    // A relative directory that is actually a symlink out of the root.
    let mut escape = offer_for(
        TransferId::generate(),
        "pwned.txt",
        4,
        &digest,
        ConflictPolicy::Overwrite,
    );
    escape.relative_dir = Some("escape".into());
    expect_reject(&mut peer, escape, 6004).await;

    // A destination that is a symlink must not be written through, even when
    // the sender asks to overwrite.
    let through_link = offer_for(
        TransferId::generate(),
        "link.txt",
        4,
        &digest,
        ConflictPolicy::Overwrite,
    );
    expect_reject(&mut peer, through_link, 6004).await;

    let (session, _) = peer.finish().await;
    session.expect("receiver ok");
    assert!(
        dir_is_empty(&outside).await,
        "symlink escape must not write outside"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conflict_rename_keeps_both_files() {
    let dir = TempDir::new("rename");
    let src = dir.join("report.txt");
    let data = payload(64 * 1024, 0xaaaa);
    write_file(&src, &data).await;
    let dst_root = dir.join("recv");
    write_file(&dst_root.join("report.txt"), b"original").await;

    let mut s_cfg = sender_config();
    s_cfg.conflict_policy = ConflictPolicy::Rename;
    let sender = FileSender::open(&src, s_cfg).await.expect("sender");
    let receiver = FileReceiver::new(receiver_config(&dst_root))
        .await
        .expect("receiver");
    let report = run_pair(sender, receiver).await;
    let outcome = report.outcome.expect("transfer");
    let destination = outcome.destination.expect("path");

    assert_eq!(
        destination.file_name().and_then(|n| n.to_str()),
        Some("report (1).txt")
    );
    assert_eq!(read_file(&dst_root.join("report.txt")).await, b"original");
    assert_eq!(read_file(&destination).await, data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overwrite_is_downgraded_without_permission() {
    let dir = TempDir::new("overwrite-downgrade");
    let src = dir.join("report.txt");
    let data = payload(32 * 1024, 0xbbbb);
    write_file(&src, &data).await;
    let dst_root = dir.join("recv");
    write_file(&dst_root.join("report.txt"), b"original").await;

    let mut s_cfg = sender_config();
    s_cfg.conflict_policy = ConflictPolicy::Overwrite;
    let sender = FileSender::open(&src, s_cfg).await.expect("sender");
    // Default config: overwrite disabled.
    let receiver = FileReceiver::new(receiver_config(&dst_root))
        .await
        .expect("receiver");
    let outcome = run_pair(sender, receiver).await.outcome.expect("transfer");
    let destination = outcome.destination.expect("path");

    assert_eq!(
        destination.file_name().and_then(|n| n.to_str()),
        Some("report (1).txt")
    );
    assert_eq!(read_file(&dst_root.join("report.txt")).await, b"original");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overwrite_replaces_when_explicitly_allowed() {
    let dir = TempDir::new("overwrite-allowed");
    let src = dir.join("report.txt");
    let data = payload(32 * 1024, 0xcccc);
    write_file(&src, &data).await;
    let dst_root = dir.join("recv");
    write_file(&dst_root.join("report.txt"), b"original").await;

    let mut s_cfg = sender_config();
    s_cfg.conflict_policy = ConflictPolicy::Overwrite;
    let sender = FileSender::open(&src, s_cfg).await.expect("sender");
    let mut r_cfg = receiver_config(&dst_root);
    r_cfg.allow_overwrite = true;
    let receiver = FileReceiver::new(r_cfg).await.expect("receiver");
    let outcome = run_pair(sender, receiver).await.outcome.expect("transfer");

    let destination = outcome.destination.expect("path");
    // The receiver works on the canonical root (macOS /var -> /private/var).
    let expected = tokio::fs::canonicalize(dst_root.join("report.txt"))
        .await
        .expect("canonical destination");
    assert_eq!(destination, expected);
    assert_eq!(read_file(&destination).await, data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn skip_policy_leaves_the_existing_file_alone() {
    let dir = TempDir::new("skip");
    let src = dir.join("keep.txt");
    let data = payload(16 * 1024, 0xdddd);
    write_file(&src, &data).await;
    let dst_root = dir.join("recv");
    write_file(&dst_root.join("keep.txt"), b"keep me").await;

    let mut s_cfg = sender_config();
    s_cfg.conflict_policy = ConflictPolicy::Skip;
    let sender = FileSender::open(&src, s_cfg).await.expect("sender");
    let receiver = FileReceiver::new(receiver_config(&dst_root))
        .await
        .expect("receiver");
    let report = run_pair(sender, receiver).await;
    let outcome = report.outcome.expect("skip completes successfully");

    assert!(outcome.skipped);
    let expected = tokio::fs::canonicalize(dst_root.join("keep.txt"))
        .await
        .expect("canonical destination");
    assert_eq!(outcome.destination.expect("path"), expected);
    assert_eq!(read_file(&dst_root.join("keep.txt")).await, b"keep me");
    assert!(
        report
            .receiver_events
            .iter()
            .any(|event| matches!(event, TransferEvent::Completed { skipped: true, .. })),
        "receiver must report a skip: {:?}",
        report.receiver_events
    );
    assert!(dir_is_empty(&dst_root.join(".er-files/tmp")).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ask_without_a_resolver_falls_back_to_skip() {
    let dir = TempDir::new("ask-fallback");
    let src = dir.join("ask.txt");
    let data = payload(8 * 1024, 0xeeee);
    write_file(&src, &data).await;
    let dst_root = dir.join("recv");
    write_file(&dst_root.join("ask.txt"), b"existing").await;

    let mut s_cfg = sender_config();
    s_cfg.conflict_policy = ConflictPolicy::Ask;
    let sender = FileSender::open(&src, s_cfg).await.expect("sender");
    let receiver = FileReceiver::new(receiver_config(&dst_root))
        .await
        .expect("receiver");
    let outcome = run_pair(sender, receiver)
        .await
        .outcome
        .expect("ask completes");

    assert!(outcome.skipped, "fallback policy is skip");
    assert_eq!(read_file(&dst_root.join("ask.txt")).await, b"existing");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ask_resolver_can_choose_rename() {
    let dir = TempDir::new("ask-rename");
    let src = dir.join("ask.txt");
    let data = payload(8 * 1024, 0xffff);
    write_file(&src, &data).await;
    let dst_root = dir.join("recv");
    write_file(&dst_root.join("ask.txt"), b"existing").await;

    let (ask_tx, mut ask_rx) = mpsc::channel::<er_files::receiver::ConflictQuery>(4);
    let resolver = tokio::spawn(async move {
        let mut handled = 0usize;
        while let Some(query) = ask_rx.recv().await {
            assert!(query.existing.exists());
            handled += 1;
            let _ = query.reply.send(ConflictPolicy::Rename);
        }
        handled
    });

    let mut s_cfg = sender_config();
    s_cfg.conflict_policy = ConflictPolicy::Ask;
    let sender = FileSender::open(&src, s_cfg).await.expect("sender");
    let mut r_cfg = receiver_config(&dst_root);
    r_cfg.ask_resolver = Some(ask_tx);
    r_cfg.ask_timeout = Duration::from_secs(5);
    let receiver = FileReceiver::new(r_cfg).await.expect("receiver");
    let outcome = run_pair(sender, receiver)
        .await
        .outcome
        .expect("ask rename");

    let destination = outcome.destination.expect("path");
    assert_eq!(
        destination.file_name().and_then(|n| n.to_str()),
        Some("ask (1).txt")
    );
    assert_eq!(read_file(&dst_root.join("ask.txt")).await, b"existing");
    assert_eq!(read_file(&destination).await, data);
    assert_eq!(resolver.await.expect("resolver join"), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejects_oversized_offers_and_malformed_digests() {
    let dir = TempDir::new("limits");
    let dst_root = dir.join("recv");
    let mut r_cfg = receiver_config(&dst_root);
    r_cfg.max_file_size = 1024;
    let receiver = FileReceiver::new(r_cfg).await.expect("receiver");
    let mut peer = ManualPeer::new(receiver).await;

    let huge = offer_for(
        TransferId::generate(),
        "huge.bin",
        2048,
        &"a".repeat(64),
        ConflictPolicy::Rename,
    );
    expect_reject(&mut peer, huge, 6005).await;

    let bad_digest = offer_for(
        TransferId::generate(),
        "bad.bin",
        10,
        "not-a-digest",
        ConflictPolicy::Rename,
    );
    expect_reject(&mut peer, bad_digest, 6008).await;

    let (session, events) = peer.finish().await;
    session.expect("receiver ok");
    assert_eq!(events.len(), 2);
    assert!(matches!(
        events[0],
        TransferEvent::Failed {
            code: ErrorCode::FileTooLarge,
            ..
        }
    ));
    assert!(matches!(
        events[1],
        TransferEvent::Failed {
            code: ErrorCode::FileTransferAborted,
            ..
        }
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn busy_receiver_rejects_after_the_queue_timeout() {
    let dir = TempDir::new("busy");
    let dst_root = dir.join("recv");
    let mut r_cfg = receiver_config(&dst_root);
    r_cfg.max_concurrent = 0;
    r_cfg.queue_timeout = Duration::from_millis(100);
    let receiver = FileReceiver::new(r_cfg).await.expect("receiver");
    let mut peer = ManualPeer::new(receiver).await;

    let offer = offer_for(
        TransferId::generate(),
        "queued.bin",
        10,
        &"c".repeat(64),
        ConflictPolicy::Rename,
    );
    expect_reject(&mut peer, offer, 6008).await;
    let (session, events) = peer.finish().await;
    session.expect("receiver ok");
    assert!(matches!(
        events[0],
        TransferEvent::Failed {
            code: ErrorCode::FileTransferAborted,
            retryable: false,
            ..
        }
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn illegal_characters_are_scrubbed_and_nested_dirs_are_created() {
    let dir = TempDir::new("scrub");
    let dst_root = dir.join("recv");
    let receiver = FileReceiver::new(receiver_config(&dst_root))
        .await
        .expect("receiver");
    let mut peer = ManualPeer::new(receiver).await;

    let id = TransferId::generate();
    let empty_digest = sha256_hex(b"");
    let mut offer = offer_for(id, "we:ird?.txt", 0, &empty_digest, ConflictPolicy::Rename);
    offer.relative_dir = Some("2026\\11".into());
    peer.send(&FileMessage::Offer(offer)).await;
    let _ = peer.next().await; // accept
    peer.send_raw(chunk_frame(id, 0, true, &[])).await;
    let mut verified = false;
    for _ in 0..6 {
        match peer.next().await {
            FileMessage::Verified { .. } => {
                verified = true;
                break;
            }
            FileMessage::Progress { .. } => continue,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert!(verified);
    let (session, _) = peer.finish().await;
    session.expect("receiver ok");

    let expected = dst_root.join("2026/11/we_ird_.txt");
    assert!(
        expected.exists(),
        "expected scrubbed nested path {expected:?}"
    );
    assert_eq!(read_file(&expected).await, Vec::<u8>::new());
}
