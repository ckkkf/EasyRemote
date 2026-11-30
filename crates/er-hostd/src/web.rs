//! 浏览器主控端的媒体桥会话（从 `main.rs` 拆出）。
//!
//! 同一套产品行为，只换传输：画面与输入事件都是产品路径上的那套，
//! 差别只在线上走 WebSocket 而不是 UDP。

use crate::*;

/// Input backend for a browser session, plus the reason when there is none.
fn build_platform_input(
    config: &NodeConfig,
) -> (Option<InputSession<PlatformPoster>>, Option<String>) {
    let layout = single_display_layout(config.capture_width, config.capture_height);
    match PlatformInputSession::platform(layout, default_input_policy()) {
        Ok(session) => (Some(session), None),
        Err(err) => {
            let reason = format!("{}: {}", err.code.token(), err.message);
            tracing::warn!(
                code = %err.code.token(),
                "input injection is unavailable (macOS Accessibility permission?): {}",
                err.message
            );
            (None, Some(reason))
        }
    }
}

/// Serve a browser controller: capture -> encode -> media bridge, input back.
///
/// This is a different transport for the same product behaviour: the frames and
/// the input events are the production ones, only the wire is a WebSocket.
pub(crate) async fn run_web_session(
    config: &NodeConfig,
    client: &mut ControlClient,
    session: er_proto::api::SessionDto,
    bridge: MediaBridgeHost,
    hello: PeerMessage,
) -> Result<()> {
    use er_daemon::duplex::CaptureSourceKind;
    let capture = CaptureConfig {
        width: config.capture_width,
        height: config.capture_height,
        fps: config.capture_fps,
        ..Default::default()
    };
    let mut encoder = EncoderConfig::new(
        config.capture_width,
        config.capture_height,
        config.capture_fps,
        config.bitrate_kbps,
    );
    encoder.gop = config.gop;
    let mut web_config = WebHostConfig::new(&config.device_name, capture, encoder);
    web_config.source = if config.capture_source == CaptureSourceKind::Synthetic {
        CaptureSourceKind::Synthetic
    } else {
        CaptureSourceKind::Platform
    };
    web_config.max_frames = config.max_frames;
    web_config.permissions = session.permissions;
    web_config.idle_timeout = duplex_idle_timeout(config);
    let (input, input_reason) = build_platform_input(config);
    web_config.input_unavailable_reason = input_reason;
    web_config.session_pin = config.session_pin.clone();

    tracing::info!(
        session = %session.id,
        "browser controller joined the media bridge; starting capture"
    );
    let (in_tx, in_rx) = mpsc::channel(64);
    let (out_tx, out_rx) = mpsc::channel(64);
    // Re-inject the Hello that the transport-selection loop already consumed.
    in_tx
        .send(WebHostInbound::Message(hello))
        .await
        .map_err(|_| {
            EasyRemoteError::new(ErrorCode::InternalError, "web session channel closed early")
        })?;
    let pump = tokio::spawn(pump_bridge(bridge, in_tx, out_rx));
    let session_id = session.id;
    let mut runtime =
        tokio::spawn(
            async move { run_web_host(session_id, web_config, in_rx, out_tx, input).await },
        );
    let (shutdown_tx, mut shutdown_rx) = oneshot::channel();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        tracing::info!("ctrl-c: ending the web session");
        let _ = shutdown_tx.send(());
    });
    let report = tokio::select! {
        report = &mut runtime => report.expect("web host runtime joins"),
        _ = &mut shutdown_rx => {
            runtime.abort();
            pump.abort();
            tracing::info!(session = %session.id, "web session stopped by ctrl-c");
            return Ok(());
        }
    };
    pump.abort();
    println!("{}", serde_json::to_string_pretty(&report)?);
    if let Ok(path) = write_session_report(
        &config.session_report_dir(),
        &session.id.to_string(),
        &report,
    ) {
        tracing::info!(path = %path.display(), "web session report written");
    }
    let _ = client
        .end_session(session.id, Some("host finished (web media)".to_string()))
        .await;
    tracing::info!(
        session = %session.id,
        hello = report.hello_acked,
        frames = report.video_frames_sent,
        input = report.input_events,
        injected = report.input_injected,
        skipped = report.input_skipped_reason.as_deref().unwrap_or("-"),
        closed = report.closed.as_deref().unwrap_or("-"),
        "web session finished"
    );
    Ok(())
}

/// Move messages between the bridge socket and the web-host runtime.
async fn pump_bridge(
    mut bridge: MediaBridgeHost,
    in_tx: mpsc::Sender<WebHostInbound>,
    mut out_rx: mpsc::Receiver<WebHostOutbound>,
) {
    loop {
        tokio::select! {
            event = bridge.events.recv() => {
                match event {
                    Some(MediaBridgeEvent::Joined { peer_present, .. }) => {
                        if in_tx.send(WebHostInbound::Joined { peer_present }).await.is_err() {
                            return;
                        }
                    }
                    Some(MediaBridgeEvent::Message(message)) => {
                        if in_tx.send(WebHostInbound::Message(message)).await.is_err() {
                            return;
                        }
                    }
                    Some(MediaBridgeEvent::Closed(reason)) => {
                        let _ = in_tx.send(WebHostInbound::Closed(reason)).await;
                        return;
                    }
                    None => {
                        let _ = in_tx.send(WebHostInbound::Closed("bridge ended".into())).await;
                        return;
                    }
                }
            }
            out = out_rx.recv() => {
                match out {
                    Some(WebHostOutbound::Video { data, keyframe, timestamp_us, codec }) => {
                        match bridge.send_video(&data, keyframe, timestamp_us, codec).await {
                            Ok(sent) if sent.is_queued() => {}
                            Ok(_) => tracing::debug!("the media bridge refused a frame (backpressure)"),
                            Err(err) => {
                                let _ = in_tx.send(WebHostInbound::Closed(err.message)).await;
                                return;
                            }
                        }
                    }
                    Some(WebHostOutbound::Control(message)) => {
                        if bridge.send_control(&message).await.is_err() {
                            return;
                        }
                    }
                    Some(WebHostOutbound::Finish { .. }) => {
                        bridge.close().await;
                        return;
                    }
                    None => {
                        bridge.close().await;
                        return;
                    }
                }
            }
        }
    }
}
