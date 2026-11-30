//! N23 排查：WebSocket 长连接到底能活多久（不依赖压测工具）。
//!
//! 跑法：`cargo test -p er-server --test ws_lifetime -- --ignored --nocapture`
//!
//! 这个用例只做一件事：连上、发 Hello、**被动读** 100 秒，记录第一帧到达时间和
//! 流结束的时间。它不写、不 ping，所以能区分「服务端主动断开」和「客户端写坏」。

mod support;

use er_core::ids::DeviceId;
use er_proto::control::SignalClientToServer;
use futures_util::{SinkExt, StreamExt};
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

#[tokio::test]
#[ignore = "跑 100 秒，手动执行"]
async fn a_passive_socket_stays_open() {
    let state = support::state().await;
    let router = support::router(&state);
    let user = support::register_user(&router, "lifetime@example.com").await;
    let device = support::register_device(
        &router,
        &user.access_token,
        "Lifetime",
        er_proto::capability::Platform::Macos,
    )
    .await;

    // 起一个真实监听（不是 oneshot），因为要长期保持 socket。
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let serve_router = router.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, serve_router).await;
    });

    let mut request = format!("ws://{addr}/api/v1/ws")
        .into_client_request()
        .expect("request");
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {}", device.device_token)
            .parse()
            .expect("header"),
    );
    let (mut socket, _) = tokio_tungstenite::connect_async(request)
        .await
        .expect("connect");

    // Hello 必须包在 Frame 里（magic + kind + 长度）；直接发裸 JSON 会被判 "bad frame magic"。
    let hello = er_proto::framing::Frame::json(
        er_proto::framing::FrameKind::Signal,
        &SignalClientToServer::Hello {
            device_id: device.device.id,
            device_token: device.device_token.clone(),
            protocol_version: er_core::version::PROTOCOL_VERSION,
        },
    )
    .expect("frame")
    .to_vec();
    socket
        .send(Message::Binary(hello))
        .await
        .expect("send hello");

    let started = Instant::now();
    let mut frames = 0usize;
    loop {
        match tokio::time::timeout(Duration::from_secs(5), socket.next()).await {
            // 有帧：记一笔继续读。
            Ok(Some(Ok(message))) => {
                frames += 1;
                println!(
                    "[{:>3}s] frame #{frames}: {message:?}",
                    started.elapsed().as_secs()
                );
            }
            // 超时：说明这 5 秒没有新帧，连接还活着，继续等。
            Err(_) => {
                println!("[{:>3}s] idle (still open)", started.elapsed().as_secs());
            }
            // 流结束：连接被对端关了。
            Ok(None) => {
                panic!(
                    "server closed the socket after {:?} (frames={frames})",
                    started.elapsed()
                );
            }
            Ok(Some(Err(err))) => {
                panic!(
                    "socket error after {:?}: {err} (frames={frames})",
                    started.elapsed()
                );
            }
        }
        if started.elapsed() > Duration::from_secs(100) {
            println!(
                "OK: still open after 100s, frames={frames}, device={}",
                DeviceId::to_string(&device.device.id)
            );
            return;
        }
    }
}
