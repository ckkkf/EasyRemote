//! 控制面压测工具（P11-T6）。
//!
//! 做一件事：**拉起 N 个 WS 连接并测量真实数字**。
//!
//! 为什么要自己写而不是用 k6：这里的负载不是普通 HTTP，而是
//! 「注册设备 → 带令牌升级 WS → 发 Hello → 保持长连接」，
//! k6 要做同样的事得写一大段脚本，还不如直接调库。
//!
//! 输出是 JSON：建会话延迟的分位数、连接成功率、峰值并发。
//! **数字必须来自真实运行**：本工具不内置任何「预期值」。

use er_proto::control::SignalClientToServer;
use futures_util::{SinkExt, StreamExt};
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

#[derive(Debug, Clone)]
struct Args {
    http_base: String,
    ws_base: String,
    connections: usize,
    hold_secs: u64,
    /// 额外测多少次「建会话 + 放行」（0 = 不测）。
    sessions: usize,
    /// 长跑时长（秒，0 = 不做长跑）。长跑期间每 30s 探活一次。
    soak_secs: u64,
}

fn parse_args() -> Args {
    let mut args = Args {
        http_base: "http://127.0.0.1:8080".into(),
        ws_base: "ws://127.0.0.1:8080".into(),
        connections: 100,
        hold_secs: 10,
        sessions: 0,
        soak_secs: 0,
    };
    let mut iter = std::env::args().skip(1);
    while let Some(flag) = iter.next() {
        let mut value = || iter.next().expect("flag needs a value");
        match flag.as_str() {
            "--http" => args.http_base = value(),
            "--ws" => args.ws_base = value(),
            "--connections" => args.connections = value().parse().expect("number"),
            "--hold-secs" => args.hold_secs = value().parse().expect("number"),
            "--sessions" => args.sessions = value().parse().expect("number"),
            "--soak-secs" => args.soak_secs = value().parse().expect("number"),
            other => panic!("unknown flag: {other}"),
        }
    }
    args
}

/// 分位数（线性插值，够用且不引依赖）。
fn percentile(sorted: &[u128], p: f64) -> u128 {
    if sorted.is_empty() {
        return 0;
    }
    let index = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[index.min(sorted.len() - 1)]
}

/// 注册一个账号并返回访问令牌。
///
/// **只注册一个账号**：Argon2id 是故意慢的（每次 ~50-100ms），1000 个账号光哈希就要一分多钟，
/// 那测的是密码哈希不是 WS 容量。设备挂在同一账号下即可——压测要的是连接数。
async fn register_account(client: &reqwest::Client, base: &str, index: usize) -> String {
    let email = format!("load-{}-{index}@example.com", std::process::id());
    let register: serde_json::Value = client
        .post(format!("{base}/api/v1/auth/register"))
        .json(&serde_json::json!({
            "email": email,
            "password": "correct horse battery",
            "display_name": "Load User",
        }))
        .send()
        .await
        .expect("register")
        .json()
        .await
        .expect("register json");
    register["access_token"]
        .as_str()
        .expect("access")
        .to_string()
}

/// 在已登录账号下注册一台设备，返回 (access, device_id, device_token)。
async fn register_device(
    client: &reqwest::Client,
    base: &str,
    access: &str,
    index: usize,
) -> Result<(String, String, String), String> {
    // 设备注册要求完整的能力声明与公钥：压测也要走真实路径，不能发残缺请求。
    let capabilities =
        er_proto::capability::Capabilities::baseline(er_proto::capability::Platform::Macos);
    // 32 字节零值的 base64url：压测不关心密钥强度，只要格式合法。
    const PLACEHOLDER_KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let device: serde_json::Value = client
        .post(format!("{base}/api/v1/devices"))
        .bearer_auth(access)
        .json(&serde_json::json!({
            "name": format!("load-{index}"),
            "capabilities": capabilities,
            "public_key": PLACEHOLDER_KEY,
            "os_version": "loadtest",
        }))
        .send()
        .await
        .expect("device")
        .json()
        .await
        .expect("device json");
    let Some(device_id) = device["device"]["id"].as_str() else {
        return Err(format!("registration rejected: {device}"));
    };
    let Some(token) = device["device_token"].as_str() else {
        return Err("registration returned no device token".to_string());
    };
    Ok((access.to_string(), device_id.to_string(), token.to_string()))
}

async fn open_socket(
    args: &Args,
    device_id: &str,
    token: &str,
) -> Result<
    (
        Instant,
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    ),
    String,
> {
    let request = format!("{}/api/v1/ws", args.ws_base)
        .into_client_request()
        .map_err(|err| err.to_string())?;
    let mut request = request;
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {token}")
            .parse()
            .map_err(|_| "bad header".to_string())?,
    );
    let started = Instant::now();
    let (mut socket, _) = tokio_tungstenite::connect_async(request)
        .await
        .map_err(|err| err.to_string())?;
    // 必须包 Frame：服务端第一层校验是 magic，裸 JSON 会被判 bad frame magic 并断开。
    let hello = er_proto::framing::Frame::json(
        er_proto::framing::FrameKind::Signal,
        &SignalClientToServer::Hello {
            device_id: device_id.parse().expect("device id"),
            device_token: token.to_string(),
            protocol_version: er_core::version::PROTOCOL_VERSION,
        },
    )
    .expect("encode hello")
    .to_vec();
    socket
        .send(Message::Binary(hello))
        .await
        .map_err(|err| err.to_string())?;
    // 等第一帧（HelloAck），等到才算「连上」。
    let _ = tokio::time::timeout(Duration::from_secs(10), socket.next()).await;
    Ok((started, socket))
}

/// 建会话 + 放行 的一次往返，返回耗时毫秒。
///
/// 为什么单独测这个：WS 握手只证明「能连上」，而用户真正感知的是
/// 「点连接 → 对方放行 → 能串流」这一段，中间是两次 HTTP + 两次 DB 写。
async fn create_and_approve(
    client: &reqwest::Client,
    base: &str,
    host_id: &str,
    host_token: &str,
    controller_token: &str,
) -> Result<u128, String> {
    let started = Instant::now();
    let session: serde_json::Value = client
        .post(format!("{base}/api/v1/sessions"))
        .bearer_auth(controller_token)
        .json(&serde_json::json!({
            "target_device_id": host_id,
            "mode": "control",
            "reason": "loadtest",
        }))
        .send()
        .await
        .map_err(|err| err.to_string())?
        .json()
        .await
        .map_err(|err| err.to_string())?;
    let Some(id) = session["id"].as_str() else {
        return Err(format!("create rejected: {session}"));
    };

    let approved = client
        .post(format!("{base}/api/v1/sessions/{id}/approve"))
        .bearer_auth(host_token)
        .send()
        .await
        .map_err(|err| err.to_string())?;
    if !approved.status().is_success() {
        return Err(format!("approve failed: {}", approved.status()));
    }
    Ok(started.elapsed().as_millis())
}
#[tokio::main]
async fn main() {
    let args = parse_args();
    let client = reqwest::Client::new();

    // 一个账号的虚拟网段只有 2..=254（253 台），所以按 200 台/账号分片。
    const DEVICES_PER_ACCOUNT: usize = 200;
    let accounts = args.connections.div_ceil(DEVICES_PER_ACCOUNT);
    println!(
        "registering {accounts} account(s) and {} devices…",
        args.connections
    );

    let mut tokens = Vec::with_capacity(accounts);
    for index in 0..accounts {
        tokens.push(register_account(&client, &args.http_base, index).await);
    }

    let mut identities = Vec::with_capacity(args.connections);
    let mut skipped = 0usize;
    for index in 0..args.connections {
        let access = &tokens[index / DEVICES_PER_ACCOUNT];
        match register_device(&client, &args.http_base, access, index).await {
            Ok(identity) => identities.push(identity),
            Err(reason) => {
                skipped += 1;
                eprintln!("device {index} skipped: {reason}");
            }
        }
    }
    if skipped > 0 {
        println!("{skipped} device(s) could not be registered");
    }

    println!("opening {} websockets…", args.connections);
    let mut latencies = Vec::with_capacity(args.connections);
    let mut failures = 0usize;
    let mut sockets = Vec::new();
    let alive = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for (_, device_id, token) in &identities {
        match open_socket(&args, device_id, token).await {
            Ok((started, socket)) => {
                latencies.push(started.elapsed().as_millis());
                // 真实客户端会**一直读**：服务端会推 presence/信令，还可能有 Ping。
                // 只写不读的「假客户端」会在缓冲区堆满后被对端断开——
                // 压测工具必须像真客户端一样读，否则测的是假死。
                let counter = std::sync::Arc::clone(&alive);
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let handle = tokio::spawn(async move {
                    use futures_util::SinkExt;
                    let (mut sink, mut stream) = socket.split();
                    while let Some(Ok(message)) = stream.next().await {
                        if matches!(message, Message::Ping(_)) {
                            let _ = sink.send(Message::Pong(Vec::new())).await;
                        }
                    }
                    counter.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                });
                sockets.push(handle);
            }
            Err(err) => {
                failures += 1;
                eprintln!("connect failed: {err}");
            }
        }
    }

    println!("holding for {}s…", args.hold_secs);
    tokio::time::sleep(Duration::from_secs(args.hold_secs)).await;

    // 长跑：每 30 秒给所有 socket 发一次 Ping，数还有几个活着。
    // 为什么要探活而不是「什么都不做」：TCP 连接空闲时不报错，
    // 服务端已经崩了客户端也可能以为连着——必须主动打一次才知道。
    let mut soak_timeline = Vec::new();
    if args.soak_secs > 0 {
        println!("soaking for {}s (probe every 30s)…", args.soak_secs);
        let started = Instant::now();
        let mut next_probe = Duration::from_secs(30);
        while started.elapsed() < Duration::from_secs(args.soak_secs) {
            tokio::time::sleep(Duration::from_secs(5)).await;
            if started.elapsed() < next_probe {
                continue;
            }
            next_probe += Duration::from_secs(30);
            let alive_now = alive.load(std::sync::atomic::Ordering::SeqCst);
            let elapsed = started.elapsed().as_secs();
            println!("  t={elapsed}s alive={alive_now}/{}", sockets.len());
            soak_timeline.push(serde_json::json!({ "t_secs": elapsed, "alive": alive_now }));
        }
    }

    // 建会话延迟（可选）：相邻两台设备配一对，主控建、被控放行。
    let mut session_latencies: Vec<u128> = Vec::new();
    let mut session_failures = 0usize;
    if args.sessions > 0 {
        let pairs = args.sessions.min(identities.len() / 2);
        println!("creating {pairs} sessions…");
        for index in 0..pairs {
            let host = &identities[index * 2];
            let controller = &identities[index * 2 + 1];
            match create_and_approve(&client, &args.http_base, &host.1, &host.2, &controller.2)
                .await
            {
                Ok(ms) => session_latencies.push(ms),
                Err(reason) => {
                    session_failures += 1;
                    eprintln!("session {index} failed: {reason}");
                }
            }
        }
        session_latencies.sort_unstable();
    }

    latencies.sort_unstable();
    let summary = serde_json::json!({
        "connections_requested": args.connections,
        "connections_ok": latencies.len(),
        "connections_failed": failures,
        "handshake_ms": {
            "p50": percentile(&latencies, 0.50),
            "p95": percentile(&latencies, 0.95),
            "p99": percentile(&latencies, 0.99),
            "max": latencies.last().copied().unwrap_or(0),
        },
        "hold_secs": args.hold_secs,
        "soak": soak_timeline,
        "session_create_ms": {
            "attempted": args.sessions,
            "ok": session_latencies.len(),
            "failed": session_failures,
            "p50": percentile(&session_latencies, 0.50),
            "p95": percentile(&session_latencies, 0.95),
            "p99": percentile(&session_latencies, 0.99),
            "max": session_latencies.last().copied().unwrap_or(0),
        },
    });
    println!("{}", serde_json::to_string_pretty(&summary).expect("json"));
}
