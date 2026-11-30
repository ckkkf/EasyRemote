//! 连接流程（从 `main.rs` 拆出，R3 单文件 ≤800 行）。
//!
//! 一次远程控制要走的全过程：建会话 → 等批准 → 等对端候选 → 打洞 → 跑串流。
//! 拆出来的原因：这是控制端最长的一段流程，跟命令行解析混在一起读不下去。

use crate::*;

pub(crate) async fn connect(config: &NodeConfig, args: &[String]) -> Result<()> {
    let selector = flag(args, "--device").ok_or_else(|| {
        EasyRemoteError::new(ErrorCode::ConfigInvalid, "connect needs --device <id|name>")
    })?;
    let duration = flag(args, "--duration")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(config.session_secs)
        .max(1);
    let expect_frames = flag(args, "--expect-frames")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(10);

    let (mut client, identity, device_id) = login(config).await?;
    let devices = client.list_devices().await?.items;
    let target = find_device(&devices, &selector).cloned().ok_or_else(|| {
        EasyRemoteError::new(
            ErrorCode::DeviceNotFound,
            format!("no device matches --device {selector}"),
        )
    })?;
    if target.id.to_string() == device_id {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionPermissionDenied,
            "cannot connect to this controller device",
        ));
    }
    tracing::info!(
        target = %target.name,
        device = %target.id,
        online = target.online,
        "creating session"
    );

    let created = client
        .create_session(SessionCreateRequest {
            target_device_id: target.id,
            permissions: Some(full_permissions()),
            mode: SessionMode::Control,
            reason: Some("er-control".to_string()),
        })
        .await?;
    println!("session {} created, waiting for host approval", created.id);
    let approved = wait_for_approval(&mut client, created.id, config.approve_timeout_secs).await?;
    let ticket = approved.ticket.clone().ok_or_else(|| {
        EasyRemoteError::new(
            ErrorCode::SessionExpired,
            "the approved session has no ticket",
        )
    })?;

    let socket = Arc::new(er_daemon::node::bind_media_socket(config.bind_addr).await?);
    let local = socket
        .local_addr()
        .map_err(|err| EasyRemoteError::new(ErrorCode::NetNoCandidatePair, err.to_string()))?;
    let own_candidates = er_daemon::node::session_candidates(
        &socket,
        &config.stun_servers,
        Duration::from_millis(1500),
    )
    .await;
    client
        .submit_candidates(created.id, own_candidates.clone())
        .await?;
    let peers = wait_for_peers(
        &mut client,
        created.id,
        local,
        &own_candidates,
        Duration::from_secs(15),
    )
    .await?;
    tracing::info!(count = peers.len(), local = %local, "peer candidates learned");

    let relay = match client.allocate_relay(created.id).await {
        Ok(allocation) => {
            parse_endpoint(&allocation.endpoint).map(|endpoint| (endpoint, allocation.tag))
        }
        Err(err) => {
            tracing::info!(code = %err.code.token(), "relay is unavailable; direct path only");
            None
        }
    };

    let mut session_config = SessionConfig::new(Role::Controller, created.id, peers[0]);
    session_config.handshake_timeout = Duration::from_secs(5);
    let (handle, path) = establish_controller(
        Arc::clone(&socket),
        local,
        &peers,
        relay,
        &identity,
        None,
        &ticket,
        session_config,
    )
    .await?;
    println!(
        "session {} established over {}",
        created.id,
        path_label(path)
    );

    let local_device = parse_device_id(&device_id)?;
    let clipboard = if config.clipboard_accept {
        let sync = ClipboardSync::new(
            PlatformBackend::default(),
            local_device,
            SyncConfig::default(),
        )?;
        Some(Arc::new(sync.with_permission(true)))
    } else {
        None
    };
    let runtime = ControllerRuntime {
        session_id: created.id,
        local_device,
        config: ControllerRuntimeConfig {
            decoder: DecoderConfig::default(),
            clipboard_poll: Duration::from_millis(300),
            max_frames: None,
            device_name: config.device_name.clone(),
            requested: full_permissions(),
        },
        clipboard,
    };
    let session = runtime.start(handle)?;

    match session
        .wait_for_decoded_frames(expect_frames, Duration::from_secs(20))
        .await
    {
        Ok(stats) => println!(
            "video: {} frames decoded at {}x{} ({} received, {} bytes)",
            stats.frames_decoded,
            stats.width,
            stats.height,
            stats.frames_received,
            stats.bytes_received
        ),
        Err(err) => eprintln!("warning: {err}"),
    }

    if let Some(text) = flag(args, "--clipboard") {
        session.send_clipboard_text(&text).await?;
        println!("clipboard: sent {} bytes", text.len());
    }
    if let Some(text) = flag(args, "--type") {
        session
            .send_input(InputEvent::Text { text: text.clone() })
            .await?;
        println!("input: sent {} characters", text.chars().count());
    }
    if let Some(spec) = flag(args, "--pointer") {
        let (x, y) = parse_pointer(&spec)?;
        session
            .send_input(InputEvent::PointerMove {
                x,
                y,
                absolute: true,
                display: 0,
            })
            .await?;
        println!("input: pointer moved to {x:.3},{y:.3} (normalised, display 0)");
    }
    if let Some(path) = flag(args, "--send-file") {
        let path = PathBuf::from(path);
        let (bytes, sha256) = er_files::hash::hash_file(&path).await?;
        println!(
            "file: sending {} ({} bytes, sha256 {sha256})",
            path.display(),
            bytes
        );
        let outcome = session
            .send_file(
                &path,
                er_files::SenderConfig::default(),
                Duration::from_secs(120),
            )
            .await?;
        if outcome.sha256 != sha256 {
            return Err(EasyRemoteError::new(
                ErrorCode::FileHashMismatch,
                "the receiver acknowledged a different digest",
            ));
        }
        println!(
            "file: verified {} bytes, resumed_from={}, destination={:?}",
            outcome.bytes, outcome.resumed_from, outcome.destination
        );
    }

    let started = Instant::now();
    let deadline = started + Duration::from_secs(duration);
    let mut ticker = tokio::time::interval(Duration::from_secs(1));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    while Instant::now() < deadline {
        tokio::select! {
            _ = ticker.tick() => {}
            _ = tokio::signal::ctrl_c() => break,
        }
        let stats = session.stats();
        let elapsed = started.elapsed().as_secs_f64().max(0.001);
        let fps = stats.frames_decoded as f64 / elapsed;
        let kbps = stats.bytes_received as f64 * 8.0 / 1000.0 / elapsed;
        println!(
            "stats: decoded={} fps={fps:.1} kbps={kbps:.0} rtt={:.2}ms dropped={} clipboard={}",
            stats.frames_decoded,
            stats.rtt_us as f64 / 1000.0,
            stats.frames_dropped,
            stats.clipboard_applied
        );
    }

    let report = session.finish(Duration::from_secs(10)).await?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    let _ = client
        .end_session(created.id, Some("controller finished".to_string()))
        .await;
    Ok(())
}

pub(crate) fn parse_device_id(raw: &str) -> Result<er_core::ids::DeviceId> {
    raw.parse().map_err(|err| {
        EasyRemoteError::new(
            ErrorCode::AuthTokenInvalid,
            "the stored device id is not a valid identifier",
        )
        .with_detail(format!("{err:?}"))
    })
}

/// Parse the value of --pointer as two normalised fractions.
///
/// Normalised coordinates keep the CLI independent of the host's pixel
/// geometry; the host maps them onto the display it is capturing.
pub(crate) fn parse_pointer(spec: &str) -> Result<(f32, f32)> {
    let mut parts = spec.split(',');
    let (Some(x), Some(y), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(EasyRemoteError::new(
            ErrorCode::ConfigInvalid,
            format!("--pointer needs \"x,y\", got {spec:?}"),
        ));
    };
    let parse = |raw: &str, axis: &str| -> Result<f32> {
        let value: f32 = raw.trim().parse().map_err(|_| {
            EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                format!("--pointer {axis} is not a number: {raw:?}"),
            )
        })?;
        if !(0.0..=1.0).contains(&value) {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigInvalid,
                format!("--pointer {axis}={value} is outside 0.0-1.0"),
            ));
        }
        Ok(value)
    };
    Ok((parse(x, "x")?, parse(y, "y")?))
}

pub(crate) fn path_label(kind: er_net::path::PathKind) -> &'static str {
    match kind {
        er_net::path::PathKind::Direct => "direct P2P",
        er_net::path::PathKind::Relay => "relay",
    }
}

pub(crate) async fn wait_for_approval(
    client: &mut ControlClient,
    session_id: er_core::ids::SessionId,
    timeout_secs: u64,
) -> Result<SessionDto> {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(1));
    loop {
        let session = client.get_session(session_id).await?;
        match session.state {
            SessionState::Approved | SessionState::Active => return Ok(session),
            SessionState::Rejected => {
                return Err(EasyRemoteError::new(
                    ErrorCode::SessionRejectedByHost,
                    "the host rejected the session",
                ))
            }
            SessionState::Expired => {
                return Err(EasyRemoteError::new(
                    ErrorCode::SessionExpired,
                    "the session expired before approval",
                ))
            }
            SessionState::Ended => {
                return Err(EasyRemoteError::new(
                    ErrorCode::SessionExpired,
                    "the session ended before approval",
                ))
            }
            SessionState::Pending => {}
        }
        if Instant::now() >= deadline {
            return Err(EasyRemoteError::new(
                ErrorCode::SessionExpired,
                "timed out waiting for the host's approval",
            ));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

pub(crate) async fn wait_for_peers(
    client: &mut ControlClient,
    session_id: er_core::ids::SessionId,
    own: SocketAddr,
    own_candidates: &[er_proto::api::CandidateDto],
    timeout: Duration,
) -> Result<Vec<SocketAddr>> {
    let deadline = Instant::now() + timeout;
    // Our own announcements come back in the merged list. Dialling them would
    // mean dialling ourselves, and treating them as "peers learned" would end
    // the wait before the other side has published anything.
    let ours: std::collections::HashSet<&str> = own_candidates
        .iter()
        .map(|candidate| candidate.address.as_str())
        .collect();
    loop {
        let merged = client.list_candidates(session_id).await?;
        let peers: Vec<SocketAddr> = peer_addresses(&merged.candidates, own)
            .into_iter()
            .filter(|address| !ours.contains(address.to_string().as_str()))
            .collect();
        if !peers.is_empty() {
            return Ok(peers);
        }
        if Instant::now() >= deadline {
            return Err(EasyRemoteError::new(
                ErrorCode::NetNoCandidatePair,
                "the host published no candidate address",
            ));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Parse the flags that only `stream` uses and run it.
pub(crate) async fn run_stream(args: &[String], data_dir: std::path::PathBuf) -> Result<()> {
    let mut options = stream::StreamOptions {
        host: String::new(),
        base_port: 0,
        seconds: 10,
        width: 1280,
        height: 720,
        fps: 30,
        bitrate_kbps: 8000,
        ..Default::default()
    };
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].as_str();
        let value = args.get(index + 1).cloned().unwrap_or_default();
        match flag {
            "--host" => {
                options.host = value;
                index += 2
            }
            "--base-port" => {
                options.base_port = value.parse().unwrap_or(0);
                index += 2
            }
            "--pin" => {
                options.pin = value;
                index += 2
            }
            "--seconds" => {
                options.seconds = value.parse().unwrap_or(10);
                index += 2
            }
            "--dump" => {
                options.dump = Some(PathBuf::from(value));
                index += 2
            }
            "--width" => {
                options.width = value.parse().unwrap_or(1280);
                index += 2
            }
            "--height" => {
                options.height = value.parse().unwrap_or(720);
                index += 2
            }
            "--fps" => {
                options.fps = value.parse().unwrap_or(30);
                index += 2
            }
            "--bitrate" => {
                options.bitrate_kbps = value.parse().unwrap_or(8000);
                index += 2
            }
            "--serve" => {
                options.serve = value.parse().ok();
                index += 2
            }
            _ => index += 1,
        }
    }
    if options.host.is_empty() || options.base_port == 0 {
        return Err(EasyRemoteError::new(
            ErrorCode::ConfigInvalid,
            "stream needs --host and --base-port",
        ));
    }
    let received = stream::run(data_dir, options).await?;
    println!("received {received} access units");
    Ok(())
}
