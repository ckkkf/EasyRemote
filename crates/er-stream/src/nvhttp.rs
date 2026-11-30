//! Host HTTP API: serverinfo and launch.
//!
//! Sunshine only answers RTSP for a connection that belongs to a launch
//! session, and a launch session is created by an HTTPS request. So the client
//! has to do this before handing the session to moonlight-common-c:
//!
//! 1. GET /serverinfo  - host state, codec support, the RTSP session URL,
//! 2. GET /launch      - start the requested app, get the session URL back.
//!
//! Both are HTTPS and both require the certificate installed by pairing.

use er_pairing::PairingIdentity;

/// What the host reports about itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostInfo {
    pub app_version: String,
    pub gfe_version: String,
    /// Bitmask of video formats the host accepts.
    pub codec_mode_support: i32,
    /// RTSP URL for the stream, with the host's port.
    pub session_url: String,
    /// "SUNSHINE_SERVER_FREE", "SUNSHINE_SERVER_BUSY", ...
    pub state: String,
    /// True when the host still considers us paired.
    pub paired: bool,
    pub host_name: String,
}

fn field(xml: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(xml[start..end].trim().to_string())
}

fn int_field(xml: &str, name: &str) -> Option<i32> {
    field(xml, name).and_then(|v| v.parse().ok())
}

/// The client library parses the host version as a four-part quad and refuses to
/// start otherwise. A locally built Sunshine reports something like
/// "0.0.0-<hash>-dirty", which is not a quad, so fall back to the protocol
/// generation the library understands.
pub fn normalize_version(raw: &str) -> String {
    let head = raw.split('-').next().unwrap_or("");
    let parts: Vec<&str> = head.split('.').collect();
    if parts.len() >= 3 && parts.iter().take(3).all(|p| p.parse::<u32>().is_ok()) {
        return raw.to_string();
    }
    // 7.1.431 is the version from which the client encrypts control packets with
    // the legacy IV scheme, which is what the host uses when no encryption
    // negotiation header is present.
    "7.1.431.-1".to_string()
}

fn http_client(identity: &PairingIdentity) -> Result<reqwest::Client, String> {
    let pem = format!(
        "{}\n{}",
        identity.cert_pem(),
        er_pairing::key_to_pem(identity.key()).map_err(|e| e.to_string())?
    );
    let tls =
        reqwest::Identity::from_pem(pem.as_bytes()).map_err(|e| format!("client identity: {e}"))?;
    reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        // The host closes the connection after each request, so do not reuse.
        .pool_max_idle_per_host(0)
        .identity(tls)
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| format!("http client: {e}"))
}

async fn get(client: &reqwest::Client, url: &str) -> Result<String, String> {
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    let status = response.status();
    let body = response.text().await.map_err(|e| format!("body: {e}"))?;
    if !status.is_success() {
        return Err(format!("host returned {status}: {body}"));
    }
    Ok(body)
}

/// Query the host's serverinfo.
pub async fn server_info(
    host: &str,
    https_port: u16,
    unique_id: &str,
    identity: &PairingIdentity,
) -> Result<HostInfo, String> {
    let client = http_client(identity)?;
    let url =
        format!("https://{host}:{https_port}/serverinfo?uniqueid={unique_id}&uuid={unique_id}");
    let body = get(&client, &url).await?;
    Ok(HostInfo {
        app_version: normalize_version(&field(&body, "appversion").unwrap_or_default()),
        gfe_version: field(&body, "GfeVersion").unwrap_or_default(),
        codec_mode_support: int_field(&body, "ServerCodecModeSupport").unwrap_or(0),
        session_url: field(&body, "SessionUrl0")
            .or_else(|| field(&body, "sessionUrl0"))
            .unwrap_or_default(),
        state: field(&body, "state").unwrap_or_default(),
        paired: int_field(&body, "PairStatus")
            .map(|v| v == 1)
            .unwrap_or(false),
        host_name: field(&body, "hostname").unwrap_or_default(),
    })
}

/// One launchable app on the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    pub id: i32,
    pub title: String,
}

/// List the host's apps. Ids are derived from the app name (CRC32), not from
/// their position, so a client must ask before launching.
pub async fn app_list(
    host: &str,
    https_port: u16,
    unique_id: &str,
    identity: &PairingIdentity,
) -> Result<Vec<AppEntry>, String> {
    let client = http_client(identity)?;
    let url = format!("https://{host}:{https_port}/applist?uniqueid={unique_id}&uuid={unique_id}");
    let body = get(&client, &url).await?;
    let mut apps = Vec::new();
    let mut rest = body.as_str();
    while let Some(start) = rest.find("<App>") {
        let after = &rest[start + 5..];
        let Some(end) = after.find("</App>") else {
            break;
        };
        let chunk = &after[..end];
        let title = field(chunk, "AppTitle").unwrap_or_default();
        let id = field(chunk, "ID").and_then(|v| v.parse::<i32>().ok());
        if let Some(id) = id {
            apps.push(AppEntry { id, title });
        }
        rest = &after[end + 6..];
    }
    Ok(apps)
}

/// Ask the host to start an app and return the RTSP URL of the session.
pub async fn launch(
    host: &str,
    https_port: u16,
    unique_id: &str,
    app_id: i32,
    rikey: &[u8; 16],
    rikey_id: u32,
    identity: &PairingIdentity,
) -> Result<String, String> {
    let client = http_client(identity)?;
    // The host requires rikey, rikeyid, localAudioPlayMode and appid even when
    // no encryption is wanted. corever is deliberately absent: the host only
    // switches RTSP to encrypted GCM when the client reports corever >= 1, and
    // moonlight-common-c speaks plaintext RTSP.
    let url = format!(
        "https://{host}:{https_port}/launch?uniqueid={unique_id}&appid={app_id}&rikey={rikey_hex}&rikeyid={rikey_id}&localAudioPlayMode=0&mode=1280x720x30&hdr=0&fps=30&surroundAudioInfo=196610",
        rikey_hex = hex::encode(rikey)
    );
    eprintln!("[launch] {url}");
    let body = get(&client, &url).await?;
    field(&body, "sessionUrl0")
        .or_else(|| field(&body, "SessionUrl0"))
        .ok_or_else(|| format!("launch returned no session url: {body}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_serverinfo_document() {
        let xml = "<?xml version=\"1.0\"?><root status_code=\"200\">\
<hostname>mac</hostname><appversion>7.1.431.-1</appversion>\
<GfeVersion>3.23.0.74</GfeVersion><ServerCodecModeSupport>1</ServerCodecModeSupport>\
<state>SUNSHINE_SERVER_FREE</state><PairStatus>1</PairStatus>\
<SessionUrl0>rtsp://10.0.0.2:59010</SessionUrl0></root>";
        assert_eq!(field(xml, "appversion").as_deref(), Some("7.1.431.-1"));
        assert_eq!(int_field(xml, "ServerCodecModeSupport"), Some(1));
        assert_eq!(
            field(xml, "SessionUrl0").as_deref(),
            Some("rtsp://10.0.0.2:59010")
        );
        assert_eq!(field(xml, "state").as_deref(), Some("SUNSHINE_SERVER_FREE"));
    }

    #[test]
    fn missing_fields_are_none() {
        let xml = "<root></root>";
        assert!(field(xml, "appversion").is_none());
        assert!(int_field(xml, "PairStatus").is_none());
    }
}
