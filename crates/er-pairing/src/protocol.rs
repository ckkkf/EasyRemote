//! The pairing exchange, mirroring Sunshine's nvhttp.cpp.

use crate::identity::PairingIdentity;
use crate::{aes_decrypt, aes_encrypt, derive_aes_key, random_bytes, PairingError};
use rsa::pkcs1v15::SigningKey;
use rsa::signature::{SignatureEncoding, Signer};
use sha2::{Digest, Sha256};

/// Result of a successful pairing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingOutcome {
    /// The host certificate in PEM form; the client pins it for later TLS.
    pub server_cert_pem: String,
}

fn field<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(&xml[start..end])
}

fn paired(xml: &str) -> bool {
    field(xml, "paired").map(|v| v.trim() == "1").unwrap_or(false)
}

fn hex_field(xml: &str, name: &str) -> Result<Vec<u8>, PairingError> {
    let raw = field(xml, name)
        .ok_or_else(|| PairingError::Protocol(format!("missing {name}")))?;
    hex::decode(raw.trim()).map_err(|e| PairingError::Protocol(format!("bad {name}: {e}")))
}

fn sign(key: &rsa::RsaPrivateKey, data: &[u8]) -> Vec<u8> {
    let signing_key = SigningKey::<Sha256>::new(key.clone());
    signing_key.sign(data).to_vec()
}

/// Extract the signature bytes of a self-signed certificate (what the host
/// compares against the client certificate it stores).
fn cert_signature(cert_pem: &str) -> Result<Vec<u8>, PairingError> {
    use x509_parser::prelude::*;
    let der: Vec<u8> = pem_body_to_der(cert_pem)?;
    let (_, cert) = X509Certificate::from_der(&der)
        .map_err(|e| PairingError::Protocol(format!("cannot parse certificate: {e}")))?;
    Ok(cert.signature_value.data.to_vec())
}

fn pem_body_to_der(cert_pem: &str) -> Result<Vec<u8>, PairingError> {
    let body: String = cert_pem
        .lines()
        .filter(|line| !line.starts_with("-----"))
        .collect();
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(body.trim())
        .map_err(|e| PairingError::Protocol(format!("bad certificate encoding: {e}")))
}

/// Run the whole pairing exchange against a Sunshine host.
pub async fn pair(
    host: &str,
    http_port: u16,
    https_port: u16,
    pin: &str,
    identity: &PairingIdentity,
) -> Result<PairingOutcome, PairingError> {
    let client = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        // Each pairing step is a separate short connection: the host closes the
        // socket after answering (the first one is a long poll held until the PIN
        // is approved), so a pooled idle connection would be dead by the time the
        // next step reuses it.
        .pool_max_idle_per_host(0)
        // The host holds the pairing request open until its PIN is approved, so this
        // is a long poll rather than a slow request.
        .timeout(std::time::Duration::from_secs(90))
        .build()
        .map_err(|e| PairingError::Protocol(format!("http client: {e}")))?;
    let http_base = format!("http://{host}:{http_port}/pair");
    // Sunshine requires a uniqueid on every pairing request and keys its
    // pending sessions by it; derive it from the client certificate so it
    // stays stable across restarts without extra state.
    let unique_id = {
        let mut hasher = Sha256::new();
        hasher.update(identity.cert_pem().as_bytes());
        hex::encode(&hasher.finalize()[..16])
    };

    // 1. salt + PIN -> AES key
    let salt = random_bytes(16);
    let aes_key = derive_aes_key(&salt, pin);

    // 2. getservercert
    let url = format!(
        "{http_base}?uniqueid={}&devicename=EasyRemote&updateState=1&phrase=getservercert&salt={}&clientcert={}",
        unique_id,
        hex::encode(&salt),
        identity.cert_hex()
    );
    let body = http_get(&client, &url).await?;
    if !paired(&body) {
        return Err(PairingError::Protocol(format!("getservercert refused: {body}")));
    }
    // The host sends its certificate as hex-encoded PEM text, not DER.
    let server_cert_raw = hex_field(&body, "plaincert")?;
    let server_cert_pem = String::from_utf8_lossy(&server_cert_raw).into_owned();
    let server_cert_der = pem_body_to_der(&server_cert_pem)?;

    // 3. clientchallenge
    let challenge = random_bytes(16);
    let encrypted = aes_encrypt(&aes_key, &challenge);
    let url = format!(
        "{http_base}?uniqueid={}&devicename=EasyRemote&updateState=1&clientchallenge={}",
        unique_id,
        hex::encode(&encrypted)
    );
    let body = http_get(&client, &url).await?;
    if !paired(&body) {
        return Err(PairingError::Protocol(format!("clientchallenge refused: {body}")));
    }
    let challenge_response = aes_decrypt(&aes_key, &hex_field(&body, "challengeresponse")?);
    if challenge_response.len() < 32 + 16 {
        return Err(PairingError::Protocol("challengeresponse too short".into()));
    }
    let server_response_hash = &challenge_response[..32];
    let server_secret = &challenge_response[32..48];

    // 4. serverchallengeresp
    let client_secret = random_bytes(16);
    let mut payload = Vec::new();
    payload.extend_from_slice(server_secret);
    payload.extend_from_slice(&cert_signature(identity.cert_pem())?);
    payload.extend_from_slice(&client_secret);
    let mut hasher = Sha256::new();
    hasher.update(&payload);
    let mut hashed = hasher.finalize().to_vec();
    hashed.resize(32, 0);
    let encrypted_hash = aes_encrypt(&aes_key, &hashed);
    let url = format!(
        "{http_base}?uniqueid={}&devicename=EasyRemote&updateState=1&serverchallengeresp={}",
        unique_id,
        hex::encode(&encrypted_hash)
    );
    let body = http_get(&client, &url).await?;
    if !paired(&body) {
        return Err(PairingError::Protocol(format!("serverchallengeresp refused: {body}")));
    }
    let pairing_secret = hex_field(&body, "pairingsecret")?;
    if pairing_secret.len() <= 16 {
        return Err(PairingError::Protocol("pairingsecret too short".into()));
    }
    let host_secret = &pairing_secret[..16];
    let host_signature = &pairing_secret[16..];

    // Verify the host signed its secret with the certificate it showed us.
    if !verify_signature(&server_cert_der, host_secret, host_signature)? {
        return Err(PairingError::BadSignature);
    }

    // The host proves it knows the PIN by hashing challenge + cert signature +
    // its secret; a mismatch means the PIN was wrong.
    let mut expected = Vec::new();
    expected.extend_from_slice(&challenge);
    expected.extend_from_slice(&cert_signature(&server_cert_pem)?);
    expected.extend_from_slice(host_secret);
    let mut hasher = Sha256::new();
    hasher.update(&expected);
    let expected_hash = hasher.finalize();
    if expected_hash.as_slice() != server_response_hash {
        return Err(PairingError::WrongPin);
    }

    // 5. clientpairingsecret
    let mut secret_payload = client_secret.clone();
    secret_payload.extend_from_slice(&sign(identity.key(), &client_secret));
    let url = format!(
        "{http_base}?uniqueid={}&devicename=EasyRemote&updateState=1&clientpairingsecret={}",
        unique_id,
        hex::encode(&secret_payload)
    );
    let body = http_get(&client, &url).await?;
    if !paired(&body) {
        return Err(PairingError::Protocol(format!("clientpairingsecret refused: {body}")));
    }

    // 6. finalise on the HTTPS port, which requires our client certificate in
    // the TLS handshake now that the host has accepted it.
    let identity_pem = format!(
        "{}\n{}",
        identity.cert_pem(),
        crate::key_to_pem(identity.key())?
    );
    let tls_identity = reqwest::Identity::from_pem(identity_pem.as_bytes())
        .map_err(|e| PairingError::Crypto(format!("cannot build client identity: {e}")))?;
    let secure_client = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .pool_max_idle_per_host(0)
        .identity(tls_identity)
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| PairingError::Protocol(format!("http client: {e}")))?;
    let url = format!(
        "https://{host}:{https_port}/pair?uniqueid={unique_id}&devicename=EasyRemote&updateState=1&phrase=pairchallenge&clientpairingsecret={}",
        hex::encode(&secret_payload)
    );
    let body = http_get(&secure_client, &url).await?;
    if !paired(&body) {
        return Err(PairingError::Protocol(format!("pairchallenge refused: {body}")));
    }

    Ok(PairingOutcome { server_cert_pem })
}

async fn http_get(client: &reqwest::Client, url: &str) -> Result<String, PairingError> {
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|e| PairingError::Protocol(format!("request failed: {e}")))?;
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|e| PairingError::Protocol(format!("body read failed: {e}")))?;
    if !status.is_success() && text.is_empty() {
        return Err(PairingError::Protocol(format!("host returned {status}")));
    }
    Ok(text)
}

fn der_to_pem(der: &[u8]) -> String {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD.encode(der);
    let mut out = String::from("-----BEGIN CERTIFICATE-----\n");
    for chunk in b64.as_bytes().chunks(64) {
        out.push_str(&String::from_utf8_lossy(chunk));
        out.push('\n');
    }
    out.push_str("-----END CERTIFICATE-----\n");
    out
}

fn verify_signature(cert_der: &[u8], data: &[u8], signature: &[u8]) -> Result<bool, PairingError> {
    use rsa::pkcs1v15::VerifyingKey;
    use rsa::signature::Verifier;
    use x509_parser::prelude::*;
    let (_, cert) = X509Certificate::from_der(cert_der)
        .map_err(|e| PairingError::Protocol(format!("cannot parse host certificate: {e}")))?;
    use rsa::pkcs8::DecodePublicKey;
    let spki = cert.public_key();
    let key = rsa::RsaPublicKey::from_public_key_der(spki.raw)
        .map_err(|e| PairingError::Protocol(format!("cannot read host key: {e}")))?;
    let verifying = VerifyingKey::<Sha256>::new(key);
    let sig = match rsa::pkcs1v15::Signature::try_from(signature) {
        Ok(sig) => sig,
        Err(_) => return Ok(false),
    };
    Ok(verifying.verify(data, &sig).is_ok())
}