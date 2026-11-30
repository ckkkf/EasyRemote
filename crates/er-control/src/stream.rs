//! `stream`: connect to a host over GameStream and report what arrives.
//!
//! This is the product's own client path: pair once, ask the host for a launch
//! session, then let moonlight-common-c drive the protocol while we decode.

use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_pairing::PairingIdentity;
use er_stream::{
    app_list, connect, launch, server_info, set_video_sink, stats, stop, ServerTarget, StreamConfig,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Options collected from the command line.
#[derive(Debug, Clone, Default)]
pub struct StreamOptions {
    pub host: String,
    /// Sunshine's base port; HTTPS is base - 5 and RTSP is base + 21.
    pub base_port: u16,
    /// PIN to use when the host has not paired with us yet.
    pub pin: String,
    pub seconds: u64,
    /// Write the received Annex B stream here for inspection.
    pub dump: Option<PathBuf>,
    /// Publish decoded frames as MJPEG on this local port.
    pub serve: Option<u16>,
    pub width: i32,
    pub height: i32,
    pub fps: i32,
    pub bitrate_kbps: i32,
}

impl StreamOptions {
    pub fn https_port(&self) -> u16 {
        self.base_port.saturating_sub(5)
    }
    pub fn rtsp_port(&self) -> u16 {
        self.base_port.saturating_add(21)
    }
}

fn fail(message: impl Into<String>) -> EasyRemoteError {
    EasyRemoteError::new(ErrorCode::NetNoCandidatePair, message)
}

/// Run the client path. Returns the number of access units received.
pub async fn run(data_dir: PathBuf, options: StreamOptions) -> Result<u64> {
    let identity = PairingIdentity::load_or_create(&data_dir, "EasyRemote")
        .map_err(|e| fail(format!("pairing identity: {e}")))?;
    let unique_id = er_pairing::unique_id(&identity);

    let mut info = server_info(&options.host, options.https_port(), &unique_id, &identity)
        .await
        .map_err(|e| fail(format!("serverinfo: {e}")))?;
    tracing::info!(host = %info.host_name, state = %info.state, paired = info.paired, "host reached");

    if !info.paired {
        if options.pin.is_empty() {
            return Err(fail("the host has not paired with this client; pass --pin"));
        }
        tracing::info!("pairing with PIN");
        er_pairing::pair(
            &options.host,
            options.base_port,
            options.https_port(),
            &options.pin,
            &identity,
        )
        .await
        .map_err(|e| fail(format!("pairing: {e}")))?;
        info = server_info(&options.host, options.https_port(), &unique_id, &identity)
            .await
            .map_err(|e| fail(format!("serverinfo after pairing: {e}")))?;
        if !info.paired {
            return Err(fail("pairing did not take effect on the host"));
        }
    }

    let apps = app_list(&options.host, options.https_port(), &unique_id, &identity)
        .await
        .map_err(|e| fail(format!("applist: {e}")))?;
    let app = apps
        .iter()
        .find(|a| a.title.eq_ignore_ascii_case("desktop"))
        .or_else(|| apps.first())
        .ok_or_else(|| fail("the host lists no launchable app"))?;
    tracing::info!(app = %app.title, id = app.id, "launching");

    let rikey: [u8; 16] = {
        let mut key = [0u8; 16];
        for (i, byte) in key.iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(53).wrapping_add(29);
        }
        key
    };
    let rikey_id: u32 = 11;
    let session_url = launch(
        &options.host,
        options.https_port(),
        &unique_id,
        app.id,
        &rikey,
        rikey_id,
        &identity,
    )
    .await
    .map_err(|e| fail(format!("launch: {e}")))?;
    tracing::info!(%session_url, "launch session created");

    let received = Arc::new(AtomicU64::new(0));

    // One sink feeds everything: the optional Annex B dump and the optional
    // decoder behind the local MJPEG view.
    let decoder_stdin = if let Some(port) = options.serve {
        let (stdin, frames) = crate::viewer::spawn_decoder()?;
        tokio::spawn(async move {
            if let Err(err) = crate::viewer::serve(port, frames).await {
                tracing::error!(error = %err.message, "MJPEG view stopped");
            }
        });
        Some(Arc::new(tokio::sync::Mutex::new(stdin)))
    } else {
        None
    };

    {
        let counter = received.clone();
        let dump_writer = match options.dump.clone() {
            Some(path) => {
                let file = std::fs::File::create(&path)
                    .map_err(|e| fail(format!("cannot create {}: {e}", path.display())))?;
                Some(std::io::BufWriter::new(file))
            }
            None => None,
        };
        let feed = decoder_stdin.clone();
        let mut dump_writer = dump_writer;
        set_video_sink(Box::new(move |unit| {
            use std::io::Write;
            counter.fetch_add(1, Ordering::Relaxed);
            if let Some(writer) = dump_writer.as_mut() {
                let _ = writer.write_all(&unit.data);
            }
            if let Some(stdin) = feed.clone() {
                let data = unit.data;
                tokio::spawn(async move {
                    use tokio::io::AsyncWriteExt;
                    let mut guard = stdin.lock().await;
                    let _ = guard.write_all(&data).await;
                });
            }
        }));
    }

    let mut target = ServerTarget::new(options.host.clone(), options.rtsp_port());
    target.app_version = info.app_version.clone();
    target.gfe_version = info.gfe_version.clone();
    target.codec_mode_support = info.codec_mode_support.max(1);

    let mut config = StreamConfig::new(
        options.width.max(320),
        options.height.max(240),
        options.fps.max(1),
        options.bitrate_kbps.max(500),
    )
    .with_input_key(rikey, rikey_id);

    connect(&target, &mut config).map_err(|e| fail(format!("connect: {e}")))?;

    let seconds = options.seconds.max(1);
    for _ in 0..seconds {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let s = stats();
        tracing::info!(
            stage = %s.stage_label,
            units = s.video_units,
            keyframes = s.keyframes,
            bytes = s.video_bytes,
            rtt_ms = ?er_stream::estimated_rtt_ms(),
            "streaming"
        );
        if s.terminated {
            break;
        }
    }

    stop();
    er_stream::clear_video_sink();
    Ok(received.load(Ordering::Relaxed))
}
