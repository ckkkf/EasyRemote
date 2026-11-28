//! Live connection against a running Sunshine.
//!
//! Ignored by default: it needs a Sunshine host on the loopback interface.
//! Run with:  cargo test -p er-stream --test live_connect -- --ignored --nocapture

use er_stream::{connect, stats, stop, ServerTarget, StreamConfig};

#[test]
#[ignore = "needs a running Sunshine host"]
fn connects_to_a_local_sunshine() {
    let target = ServerTarget::new("127.0.0.1", 59010);
    let mut config = StreamConfig::new(1280, 720, 30, 3000);
    match connect(&target, &mut config) {
        Ok(()) => println!("LiStartConnection accepted"),
        Err(err) => {
            println!("LiStartConnection refused: {err}");
            return;
        }
    }
    for _ in 0..10 {
        std::thread::sleep(std::time::Duration::from_millis(800));
        let s = stats();
        println!(
            "stage={} ({}), video_units={}, keyframes={}, bytes={}, audio={}, terminated={}, err={}",
            s.stage, s.stage_label, s.video_units, s.keyframes, s.video_bytes, s.audio_samples, s.terminated, s.last_error
        );
        if s.terminated {
            break;
        }
    }
    stop();
}
