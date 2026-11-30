//! Local MJPEG view of a live stream.
//!
//! The decoded picture has to reach a screen somehow, and the product's UI is a
//! web view. So the client decodes H.264 with ffmpeg and republishes the frames
//! as MJPEG over HTTP, which any browser renders in an <img> tag without extra
//! plugins.

use er_core::error::{EasyRemoteError, ErrorCode, Result};
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::broadcast;

/// A decoded frame, ready to be wrapped in a multipart part.
pub type Frame = Arc<Vec<u8>>;

/// Spawns ffmpeg and returns a sender for access units plus a frame receiver.
pub fn spawn_decoder() -> Result<(tokio::process::ChildStdin, broadcast::Receiver<Frame>)> {
    let mut child = tokio::process::Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            // Low latency: no lookahead, no frame reordering buffer growth.
            "-fflags",
            "nobuffer",
            "-flags",
            "low_delay",
            "-f",
            "h264",
            "-i",
            "pipe:0",
            "-f",
            "mjpeg",
            "-q:v",
            "6",
            "-vf",
            "scale=1280:-2",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| {
            EasyRemoteError::new(
                ErrorCode::MediaEncoderUnavailable,
                format!("cannot start ffmpeg: {e}"),
            )
        })?;

    let stdin = child.stdin.take().ok_or_else(|| {
        EasyRemoteError::new(
            ErrorCode::MediaEncoderUnavailable,
            "ffmpeg stdin unavailable",
        )
    })?;
    let mut stdout = child.stdout.take().ok_or_else(|| {
        EasyRemoteError::new(
            ErrorCode::MediaEncoderUnavailable,
            "ffmpeg stdout unavailable",
        )
    })?;

    let (tx, rx) = broadcast::channel::<Frame>(8);
    tokio::spawn(async move {
        let mut buffer: Vec<u8> = Vec::with_capacity(1 << 20);
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            let read = match stdout.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            buffer.extend_from_slice(&chunk[..read]);
            // Split on JPEG SOI/EOI markers.
            while let Some(start) = find_marker(&buffer, &[0xFF, 0xD8]) {
                let Some(rel_end) = find_marker(&buffer[start..], &[0xFF, 0xD9]) else {
                    break;
                };
                let end = start + rel_end + 2;
                let frame: Frame = Arc::new(buffer[start..end].to_vec());
                let _ = tx.send(frame);
                buffer.drain(..end);
            }
            if buffer.len() > 4 << 20 {
                buffer.clear();
            }
        }
    });

    // The child is owned by the task above; leaking the handle is fine because
    // the process dies with its stdin when the session ends.
    tokio::spawn(async move {
        let _ = child.wait().await;
    });

    Ok((stdin, rx))
}

fn find_marker(haystack: &[u8], marker: &[u8; 2]) -> Option<usize> {
    haystack.windows(2).position(|w| w == marker)
}

/// Serve MJPEG at `/` on the given port until the process ends.
pub async fn serve(port: u16, mut frames: broadcast::Receiver<Frame>) -> Result<()> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|e| {
            EasyRemoteError::new(
                ErrorCode::NetNoCandidatePair,
                format!("cannot bind {port}: {e}"),
            )
        })?;
    tracing::info!(port, "MJPEG view at http://127.0.0.1:{port}/");

    let latest: Arc<tokio::sync::Mutex<Option<Frame>>> = Arc::new(tokio::sync::Mutex::new(None));
    let hub = latest.clone();
    tokio::spawn(async move {
        while let Ok(frame) = frames.recv().await {
            *hub.lock().await = Some(frame);
        }
    });

    loop {
        let Ok((mut socket, _)) = listener.accept().await else {
            continue;
        };
        let latest = latest.clone();
        tokio::spawn(async move {
            let _ = socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: multipart/x-mixed-replace; boundary=frame\r\nCache-Control: no-store\r\n\r\n",
                )
                .await;
            loop {
                let frame = latest.lock().await.clone();
                let Some(frame) = frame else {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    continue;
                };
                let header = format!(
                    "--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
                    frame.len()
                );
                if socket.write_all(header.as_bytes()).await.is_err() {
                    return;
                }
                if socket.write_all(&frame).await.is_err() {
                    return;
                }
                if socket.write_all(b"\r\n").await.is_err() {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(33)).await;
            }
        });
    }
}
