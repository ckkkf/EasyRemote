//! Live pairing against a running Sunshine.
//!
//! Ignored by default: needs a host on the loopback interface whose web UI
//! credentials are known. The PIN must be delivered to the host while the
//! exchange is waiting, which is what the web UI (or its API) does.
//!
//! cargo test -p er-pairing --test live_pair -- --ignored --nocapture

use er_pairing::{pair, PairingIdentity};

#[tokio::test]
#[ignore = "needs a running Sunshine host"]
async fn pairs_with_a_local_sunshine() {
    let dir = std::env::temp_dir().join("er-pairing-live");
    let identity = PairingIdentity::load_or_create(&dir, "EasyRemote").expect("identity");
    let pin = "1234";

    let host = std::env::var("ER_PAIR_HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
    let http: u16 = 58989;
    let https: u16 = 58984;
    let web: u16 = 58990;

    let pairing = tokio::spawn(async move { pair(&host, http, https, pin, &identity).await });

    // Deliver the PIN the way the web UI would.
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    let client = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    // Sunshine lists pending pairing requests, then approves one by pairing_id.
    let listed = client
        .get(format!("https://127.0.0.1:{web}/api/pin"))
        .basic_auth("easyremote", Some("live-test-password"))
        .send()
        .await;
    let pairing_id = match listed {
        Ok(r) => {
            let status = r.status();
            let body = r.text().await.unwrap_or_default();
            println!("pending pairings status: {status}");
            println!("pending pairings: {body}");
            let parsed: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
            let id = parsed
                .get("pairings")
                .and_then(|v| v.as_array())
                .and_then(|a| a.first())
                .and_then(|v| v.get("id"))
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            id
        }
        Err(e) => {
            println!("listing pending pairings failed: {e}");
            String::new()
        }
    };
    let response = client
        .post(format!("https://127.0.0.1:{web}/api/pin"))
        .basic_auth("easyremote", Some("live-test-password"))
        .json(
            &serde_json::json!({ "pairing_id": pairing_id, "pin": pin, "name": "EasyRemote Test" }),
        )
        .send()
        .await;
    match &response {
        Ok(r) => println!("pin submission: HTTP {}", r.status()),
        Err(e) => println!("pin submission failed: {e}"),
    }

    match pairing.await.expect("join") {
        Ok(outcome) => {
            println!(
                "PAIRED, host certificate {} bytes",
                outcome.server_cert_pem.len()
            );
            assert!(outcome.server_cert_pem.contains("BEGIN CERTIFICATE"));
        }
        Err(err) => panic!("pairing failed: {err:?}"),
    }
}
