//! 被控端的会话执行（从 `main.rs` 拆出，R3 单文件 ≤800 行）。
//!
//! 一次会话要干的事：连控制面 → 拉起采集/输入 → 建对端连接 → 跑完 → 上报结束。
//! 拆出来的原因：这是被控端最长的一段流程，跟命令行解析混在一起没人读得下去。

use crate::web::run_web_session;
use crate::*;

pub(crate) async fn build_session_client(
    config: &NodeConfig,
    stored: &StoredDevice,
) -> Result<ControlClient> {
    let mut client = ControlClient::new(&config.server_url)?;
    client.set_device_token(stored.device_token.clone());
    // 有签名密钥就接上：设备令牌请求会自动带 X-ER-Signature（P2-T6）。
    // 老 `device.json` 里没有这一项，那就继续不签——服务端 `require_signature`
    // 默认关，所以不签也能用；开了就必须重新注册设备拿到密钥。
    if let Some(signing_key) = stored.signing_key.as_ref() {
        client.set_signing_key(stored.device_id.clone(), signing_key.clone());
    }
    // 指纹同理：服务端开了 require_fingerprint 就必须带，否则令牌换机器会 403。
    if let Some(fingerprint) = stored.fingerprint.as_ref() {
        client.set_fingerprint(fingerprint.clone());
    }
    // 上报安全姿态：服务端只写审计（client.posture），不据此拦截。
    // 失败不影响主流程——姿态是线索，不是闸门。
    let posture = er_client_api::security_posture();
    if let Err(err) = client
        .report_posture(er_proto::api::PostureRequest {
            debugger_attached: posture.debugger_attached,
            debug_symbols: posture.debug_symbols,
        })
        .await
    {
        tracing::warn!(error = %err.message, "failed to report security posture");
    }
    Ok(client)
}

pub(crate) async fn run_session(
    config: &NodeConfig,
    client: &mut ControlClient,
    identity: &DeviceIdentity,
    stored: &StoredDevice,
    session: er_proto::api::SessionDto,
    device_id: er_core::ids::DeviceId,
) -> Result<()> {
    use er_daemon::duplex::CaptureSourceKind;
    // Auto-approval (server-side require_approval = false) delivers a session
    // that is already Approved; approving again would be rejected with
    // SessionAlreadyActive, so fetch the ticket instead.
    let approved = if session.state == er_proto::api::SessionState::Approved {
        client.get_session(session.id).await?
    } else {
        client.approve_session(session.id, None).await?
    };
    let ticket = approved.ticket.clone().ok_or_else(|| {
        EasyRemoteError::new(
            ErrorCode::SessionExpired,
            "the control plane approved the session without a ticket",
        )
    })?;

    let socket = Arc::new(er_daemon::node::bind_media_socket(config.bind_addr).await?);
    let local = socket
        .local_addr()
        .map_err(|err| EasyRemoteError::new(ErrorCode::NetNoCandidatePair, err.to_string()))?;
    client
        .submit_candidates(
            session.id,
            er_daemon::node::session_candidates(
                &socket,
                &config.stun_servers,
                std::time::Duration::from_millis(1500),
            )
            .await,
        )
        .await?;

    let relay = match client.allocate_relay(session.id).await {
        Ok(allocation) => er_daemon::node::parse_endpoint(&allocation.endpoint)
            .map(|endpoint| (endpoint, allocation.tag)),
        Err(err) => {
            tracing::info!(code = %err.code.token(), "relay is unavailable; direct path only");
            None
        }
    };

    let mut session_config = SessionConfig::new(
        Role::Host,
        session.id,
        SocketAddr::from(([127, 0, 0, 1], 9)),
    );
    session_config.handshake_timeout = std::time::Duration::from_secs(15);
    session_config.ws_media = WsMediaConfig::enabled();

    // A browser cannot start the UDP handshake, so the media bridge is opened
    // first: by the time the page joins, the host must already be in the room.
    let mut bridge = if config.web_media {
        match MediaBridgeHost::connect(
            &config.media_bridge_url(session.id),
            session.id,
            device_id,
            &stored.device_token,
            WsMediaConfig::enabled(),
        )
        .await
        {
            Ok(bridge) => Some(bridge),
            Err(err) => {
                tracing::warn!(
                    code = %err.code.token(),
                    message = %err.message,
                    "the media bridge is unavailable; a browser controller can manage this device but will not see the screen"
                );
                None
            }
        }
    } else {
        tracing::info!("web_media = false: browser controllers get no video from this host");
        None
    };

    tracing::info!(
        session = %session.id,
        local = %local,
        relay = relay.is_some(),
        bridge = bridge.is_some(),
        "waiting for the controller handshake or a browser join"
    );
    let udp_task = {
        let socket = Arc::clone(&socket);
        let identity = identity.clone();
        let ticket = ticket.clone();
        tokio::spawn(async move {
            establish_host(
                socket,
                local,
                &identity,
                None,
                &ticket,
                session_config,
                relay.as_ref().map(|(endpoint, _)| *endpoint),
                relay.as_ref().map(|(_, tag)| *tag).unwrap_or(0),
            )
            .await
        })
    };

    // Whichever side announces first wins: a browser sends its peer Hello on the
    // bridge, a native controller starts the Noise handshake.
    let mut udp_result: Option<Result<er_agent::session::SessionHandle>> = None;
    let mut web_hello: Option<PeerMessage> = None;
    let mut udp_task = udp_task;
    if let Some(bridge_host) = bridge.as_mut() {
        let join_window = Duration::from_secs(config.browser_join_timeout_secs.max(5));
        let deadline = tokio::time::Instant::now() + join_window;
        loop {
            tokio::select! {
                event = bridge_host.events.recv() => {
                    match event {
                        Some(MediaBridgeEvent::Message(message @ PeerMessage::Hello { .. })) => {
                            web_hello = Some(message);
                            break;
                        }
                        Some(MediaBridgeEvent::Closed(reason)) => {
                            tracing::info!(reason, "the media bridge closed before a browser joined");
                            break;
                        }
                        Some(_) => continue,
                        None => break,
                    }
                }
                result = &mut udp_task => {
                    udp_result = Some(result.expect("host handshake task joins"));
                    break;
                }
                _ = tokio::time::sleep_until(deadline) => {
                    tracing::warn!(
                        seconds = join_window.as_secs(),
                        "neither a browser nor a native controller arrived in time"
                    );
                    break;
                }
            }
        }
    }

    if let Some(hello) = web_hello {
        udp_task.abort();
        let bridge = bridge
            .take()
            .expect("bridge is present when a hello arrived");
        return run_web_session(config, client, session, bridge, hello).await;
    }
    let handle = match udp_result {
        Some(result) => result?,
        None => udp_task.await.expect("host handshake task joins")?,
    };
    tracing::info!(session = %session.id, remote = %handle.remote, "session established");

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
    let mut host_config = HostRuntimeConfig::new(&config.device_name, capture, encoder);
    host_config.source = if config.capture_source == CaptureSourceKind::Synthetic {
        CaptureSourceKind::Synthetic
    } else {
        CaptureSourceKind::Platform
    };
    host_config.receive_dir = config.receive_dir.clone();
    host_config.max_frames = config.max_frames;
    host_config.permissions = approved.permissions;
    host_config.clipboard_poll = std::time::Duration::from_millis(500);
    host_config.idle_timeout = duplex_idle_timeout(config);
    if host_config.idle_timeout.is_none() {
        tracing::warn!("idle_timeout_secs = 0: a killed controller will leave this session open");
    }

    let layout = single_display_layout(config.capture_width, config.capture_height);
    let input = match PlatformInputSession::platform(layout, default_input_policy()) {
        Ok(session) => Some(session),
        Err(err) => {
            tracing::warn!(
                code = %err.code.token(),
                "input injection is unavailable (macOS Accessibility permission?): {}",
                err.message
            );
            None
        }
    };
    let clipboard = if config.clipboard_enabled {
        let sync =
            ClipboardSync::new(PlatformBackend::default(), device_id, SyncConfig::default())?;
        Some(Arc::new(
            sync.with_permission(config.clipboard_allow_remote_write),
        ))
    } else {
        None
    };

    let runtime = HostRuntime::new(session.id, host_config, clipboard, input);
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        tracing::info!("ctrl-c: ending the session");
        let _ = shutdown_tx.send(());
    });
    let report = runtime.run(handle, shutdown_rx).await?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    if let Ok(path) = write_session_report(
        &config.session_report_dir(),
        &session.id.to_string(),
        &report,
    ) {
        tracing::info!(path = %path.display(), "session report written");
    }
    let _ = client
        .end_session(session.id, Some("host finished".to_string()))
        .await;
    tracing::info!(
        session = %session.id,
        hello = report.hello_acked,
        input = report.input_events,
        files = report.files_received.len(),
        "session finished"
    );
    Ok(())
}
