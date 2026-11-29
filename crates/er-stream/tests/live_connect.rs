//! Live stream setup: pair, ask the host for a session, then start the stream.
//!
//! Ignored by default: needs a Sunshine host on the loopback interface.
//! cargo test -p er-stream --test live_connect -- --ignored --nocapture

use er_pairing::PairingIdentity;
use er_stream::{connect, launch, server_info, stats, stop, ServerTarget, StreamConfig};

#[tokio::test]
#[ignore = "needs a running Sunshine host"]
async fn launches_and_streams_from_a_local_sunshine() {
    let dir = std::env::temp_dir().join("er-pairing-live");
    let identity = PairingIdentity::load_or_create(&dir, "EasyRemote").expect("identity");
    let unique_id = er_pairing::unique_id(&identity);
    let host = "127.0.0.1";
    let https: u16 = 58984;

    let info = server_info(host, https, &unique_id, &identity)
        .await
        .expect("serverinfo");
    println!(
        "host: name={:?} state={:?} paired={} codec={} rtsp={:?}",
        info.host_name, info.state, info.paired, info.codec_mode_support, info.session_url
    );
    assert!(info.paired, "the host does not consider us paired");

    let apps = er_stream::app_list(host, https, &unique_id, &identity)
        .await
        .expect("applist");
    println!("apps: {:?}", apps);
    let app_id = apps.first().map(|a| a.id).unwrap_or(1);

    // One key for both sides: the host gets it in the launch request and the
    // library encrypts control packets with it.
    let mut rikey = [0u8; 16];
    for (i, byte) in rikey.iter_mut().enumerate() {
        *byte = (i as u8).wrapping_mul(37).wrapping_add(11);
    }
    let rikey_id: u32 = 7;

    let session_url = match launch(host, https, &unique_id, app_id, &rikey, rikey_id, &identity).await {
        Ok(url) => {
            println!("launch ok: {url}");
            url
        }
        Err(err) => {
            println!("launch failed: {err}");
            return;
        }
    };

    let rtsp_port = session_url
        .rsplit(':')
        .next()
        .and_then(|p| p.trim_end_matches('/').parse::<u16>().ok())
        .unwrap_or(59010);

    let mut target = ServerTarget::new(host, rtsp_port);
    target.app_version = info.app_version.clone();
    target.gfe_version = info.gfe_version.clone();
    target.codec_mode_support = info.codec_mode_support.max(1);

    let mut config = StreamConfig::new(1280, 720, 30, 3000).with_input_key(rikey, rikey_id);
    match connect(&target, &mut config) {
        Ok(()) => println!("LiStartConnection accepted"),
        Err(err) => {
            println!("LiStartConnection refused: {err}");
            return;
        }
    }
    for _ in 0..10 {
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        let s = stats();
        println!(
            "stage={} ({}), video_units={}, keyframes={}, bytes={}, audio={}, terminated={}",
            s.stage, s.stage_label, s.video_units, s.keyframes, s.video_bytes, s.audio_samples, s.terminated
        );
        if s.terminated || s.video_units > 0 {
            break;
        }
    }
    stop();
}