//! Authentication: passwords, access tokens, device tokens and refresh
//! rotation.
//!
//! * Passwords use Argon2id with a per-user salt.
//! * Access tokens are self-signed HMAC-SHA256 JWTs (header.payload.signature)
//!   carrying sub/exp/iat/jti/typ.
//! * Device tokens are opaque random strings; only their SHA-256 digest is
//!   persisted.
//! * Refresh tokens rotate on every use and reuse revokes the whole family.

use crate::db::{self, Db, DeviceRecord, RefreshRecord, UserRecord};
use crate::state::AppState;
use crate::util::{
    b64url_decode, b64url_encode, constant_time_eq, hmac_sha256, hmac_verify, now_ms, random_bytes,
    random_token, secs_to_ms, sha256_hex,
};
use argon2::password_hash::{
    rand_core::OsRng as PasswordOsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString,
};
use argon2::Argon2;
use axum::http::HeaderMap;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::UserId;
use er_proto::api::{TokenPair, UserDto};
use serde::{Deserialize, Serialize};

/// Access token type marker.
pub const ACCESS_TOKEN_TYPE: &str = "access";
/// Prefix of opaque device tokens.
pub const DEVICE_TOKEN_PREFIX: &str = "erd";
/// Prefix of opaque refresh tokens.
pub const REFRESH_TOKEN_PREFIX: &str = "rt";
const JWT_HEADER_JSON: &str = r#"{"alg":"HS256","typ":"JWT"}"#;

/// Claims carried by an access token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessClaims {
    pub sub: String,
    pub exp: i64,
    pub iat: i64,
    pub jti: String,
    pub typ: String,
}

impl AccessClaims {
    /// Parse the subject back into a typed identifier.
    pub fn user_id(&self) -> Result<UserId> {
        self.sub.parse::<UserId>().map_err(|err| {
            EasyRemoteError::new(ErrorCode::AuthTokenInvalid, "invalid token subject")
                .with_detail(err.to_string())
        })
    }
}

/// A freshly issued access token plus its claims.
#[derive(Debug, Clone)]
pub struct IssuedAccessToken {
    pub token: String,
    pub claims: AccessClaims,
}

/// Hash a password with Argon2id. Blocking; callers on async paths must use
/// hash_password_async.
pub fn hash_password(password: &str) -> Result<String> {
    let salt = SaltString::generate(&mut PasswordOsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|err| {
            EasyRemoteError::new(ErrorCode::InternalError, "password hashing failed")
                .with_detail(err.to_string())
        })
}

/// Run password hashing on the blocking pool.
pub async fn hash_password_async(password: String) -> Result<String> {
    tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|err| {
            EasyRemoteError::new(ErrorCode::InternalError, "password hashing task failed")
                .with_detail(err.to_string())
        })?
}

/// Verify a password against a stored PHC string.
pub fn verify_password(password_hash: &str, password: &str) -> bool {
    let parsed = match PasswordHash::new(password_hash) {
        Ok(parsed) => parsed,
        Err(_) => return false,
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Verify on the blocking pool.
pub async fn verify_password_async(password_hash: String, password: String) -> bool {
    tokio::task::spawn_blocking(move || verify_password(&password_hash, &password))
        .await
        .unwrap_or(false)
}

/// Enforce a minimal password policy. Returns the accepted password unchanged.
pub fn check_password_policy(password: &str) -> Result<()> {
    let len = password.chars().count();
    if !(8..=256).contains(&len) {
        return Err(EasyRemoteError::new(
            ErrorCode::AuthPasswordPolicy,
            "password must be between 8 and 256 characters",
        ));
    }
    if password.trim().is_empty() {
        return Err(EasyRemoteError::new(
            ErrorCode::AuthPasswordPolicy,
            "password must not be blank",
        ));
    }
    Ok(())
}

/// Normalise and validate an email address.
pub fn normalize_email(email: &str) -> Result<String> {
    let email = email.trim().to_ascii_lowercase();
    let valid = email.len() <= 254
        && !email.contains(char::is_whitespace)
        && match email.split_once('@') {
            Some((local, domain)) => {
                !local.is_empty()
                    && !local.contains('@')
                    && !domain.contains('@')
                    && domain.contains('.')
                    && !domain.starts_with('.')
                    && !domain.ends_with('.')
            }
            None => false,
        };
    if !valid {
        return Err(EasyRemoteError::new(
            crate::error::BAD_REQUEST,
            "email address is invalid",
        ));
    }
    Ok(email)
}

/// Validate and trim a display name.
pub fn normalize_display_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(EasyRemoteError::new(
            crate::error::BAD_REQUEST,
            "display_name must be between 1 and 64 characters",
        ));
    }
    Ok(name.to_string())
}

/// Sign an access token for a user.
pub fn issue_access_token(
    secret: &[u8],
    user_id: UserId,
    ttl_secs: u64,
    now: i64,
) -> Result<IssuedAccessToken> {
    let issued_at = now / 1000;
    let claims = AccessClaims {
        sub: user_id.to_string(),
        exp: issued_at.saturating_add(ttl_secs as i64),
        iat: issued_at,
        jti: hex::encode(&random_bytes(12)),
        typ: ACCESS_TOKEN_TYPE.to_string(),
    };
    let payload = serde_json::to_vec(&claims)?;
    let signing_input = format!(
        "{}.{}",
        b64url_encode(JWT_HEADER_JSON.as_bytes()),
        b64url_encode(&payload)
    );
    let signature = hmac_sha256(secret, signing_input.as_bytes());
    let token = format!("{signing_input}.{}", b64url_encode(&signature));
    Ok(IssuedAccessToken { token, claims })
}

/// Verify signature, shape and expiry of an access token.
pub fn verify_access_token(secret: &[u8], token: &str, now: i64) -> Result<AccessClaims> {
    let mut parts = token.split('.');
    let (header_b64, payload_b64, signature_b64) =
        match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(h), Some(p), Some(s), None) => (h, p, s),
            _ => {
                return Err(EasyRemoteError::new(
                    ErrorCode::AuthTokenInvalid,
                    "access token must have three segments",
                ))
            }
        };
    let header = b64url_decode(header_b64).map_err(|_| {
        EasyRemoteError::new(
            ErrorCode::AuthTokenInvalid,
            "access token header is malformed",
        )
    })?;
    let header: serde_json::Value = serde_json::from_slice(&header).map_err(|_| {
        EasyRemoteError::new(
            ErrorCode::AuthTokenInvalid,
            "access token header is malformed",
        )
    })?;
    if header.get("alg").and_then(|v| v.as_str()) != Some("HS256") {
        return Err(EasyRemoteError::new(
            ErrorCode::AuthTokenInvalid,
            "unsupported access token algorithm",
        ));
    }
    let signature = b64url_decode(signature_b64).map_err(|_| {
        EasyRemoteError::new(
            ErrorCode::AuthTokenInvalid,
            "access token signature is malformed",
        )
    })?;
    let signing_input = format!("{header_b64}.{payload_b64}");
    if !hmac_verify(secret, signing_input.as_bytes(), &signature) {
        return Err(EasyRemoteError::new(
            ErrorCode::AuthTokenInvalid,
            "access token signature mismatch",
        ));
    }
    let payload = b64url_decode(payload_b64).map_err(|_| {
        EasyRemoteError::new(
            ErrorCode::AuthTokenInvalid,
            "access token payload is malformed",
        )
    })?;
    let claims: AccessClaims = serde_json::from_slice(&payload).map_err(|_| {
        EasyRemoteError::new(
            ErrorCode::AuthTokenInvalid,
            "access token payload is malformed",
        )
    })?;
    if claims.typ != ACCESS_TOKEN_TYPE {
        return Err(EasyRemoteError::new(
            ErrorCode::AuthTokenInvalid,
            "access token has an unexpected type",
        ));
    }
    if claims.exp <= now / 1000 {
        return Err(EasyRemoteError::new(
            ErrorCode::AuthTokenExpired,
            "access token expired",
        ));
    }
    claims.user_id()?;
    Ok(claims)
}

/// A generated refresh token and the digest to persist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedRefreshToken {
    pub raw: String,
    pub jti: String,
    pub token_hash: String,
}

/// Generate a refresh token of the form rt_<jti>_<secret>.
pub fn generate_refresh_token() -> GeneratedRefreshToken {
    let jti = hex::encode(random_bytes(16));
    let secret = hex::encode(random_bytes(32));
    let raw = format!("{REFRESH_TOKEN_PREFIX}_{jti}_{secret}");
    let token_hash = sha256_hex(raw.as_bytes());
    GeneratedRefreshToken {
        raw,
        jti,
        token_hash,
    }
}

/// Extract the lookup key from a refresh token.
pub fn parse_refresh_token(raw: &str) -> Result<String> {
    let rest = raw
        .strip_prefix(&format!("{REFRESH_TOKEN_PREFIX}_"))
        .ok_or_else(|| {
            EasyRemoteError::new(ErrorCode::AuthTokenInvalid, "refresh token is malformed")
        })?;
    let (jti, secret) = rest.split_once('_').ok_or_else(|| {
        EasyRemoteError::new(ErrorCode::AuthTokenInvalid, "refresh token is malformed")
    })?;
    if jti.len() != 32 || secret.len() != 64 || !jti.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(EasyRemoteError::new(
            ErrorCode::AuthTokenInvalid,
            "refresh token is malformed",
        ));
    }
    Ok(jti.to_string())
}

/// Constant-time compare of a presented refresh token against the stored hash.
pub fn refresh_token_matches(stored_hash: &str, raw: &str) -> bool {
    constant_time_eq(
        stored_hash.as_bytes(),
        sha256_hex(raw.as_bytes()).as_bytes(),
    )
}

/// Generate an opaque device token; returns (raw token, persisted hash).
pub fn generate_device_token() -> (String, String) {
    let raw = random_token(DEVICE_TOKEN_PREFIX, 32);
    let hash = sha256_hex(raw.as_bytes());
    (raw, hash)
}

/// Hash a presented device token for lookup.
pub fn device_token_hash(raw: &str) -> String {
    sha256_hex(raw.as_bytes())
}

/// Authenticated caller identity.
#[derive(Debug, Clone)]
pub struct AuthContext {
    pub user: UserRecord,
    pub device: Option<DeviceRecord>,
}

impl AuthContext {
    /// Require a device-scoped credential.
    pub fn require_device(&self) -> Result<&DeviceRecord> {
        self.device.as_ref().ok_or_else(|| {
            EasyRemoteError::new(
                ErrorCode::AuthForbidden,
                "this endpoint requires a device token",
            )
        })
    }
}

fn bearer_token(headers: &HeaderMap) -> Option<String> {
    let raw = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let mut parts = raw.split_whitespace();
    let scheme = parts.next()?;
    let value = parts.next()?;
    if parts.next().is_some() || !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    Some(value.to_string())
}

/// Resolve the caller from an Authorization header.
pub async fn authenticate(state: &AppState, headers: &HeaderMap) -> Result<AuthContext> {
    let token = bearer_token(headers).ok_or_else(|| {
        EasyRemoteError::new(
            ErrorCode::AuthTokenInvalid,
            "missing or malformed bearer token",
        )
    })?;
    if token.starts_with(&format!("{DEVICE_TOKEN_PREFIX}_")) {
        let token_hash = device_token_hash(&token);
        let device = state
            .db
            .call_domain(move |conn| Ok(db::find_device_by_token_hash(conn, &token_hash)?))
            .await?
            .ok_or_else(|| {
                EasyRemoteError::new(ErrorCode::AuthTokenInvalid, "unknown device token")
            })?;
        if device.revoked {
            return Err(EasyRemoteError::new(
                ErrorCode::DeviceRevoked,
                "device token was revoked",
            ));
        }
        let user = state
            .db
            .call_domain(move |conn| Ok(db::find_user_by_id(conn, device.user_id)?))
            .await?
            .ok_or_else(|| {
                EasyRemoteError::new(ErrorCode::AuthTokenInvalid, "device owner no longer exists")
            })?;
        let seen = now_ms();
        if let Err(err) = state
            .db
            .call_domain(move |conn| Ok(db::touch_device(conn, device.id, seen)?))
            .await
        {
            tracing::warn!(error = %err, "failed to update device last_seen");
        }
        return Ok(AuthContext {
            user,
            device: Some(device),
        });
    }

    let claims = verify_access_token(state.config.jwt_secret.as_bytes(), &token, now_ms())?;
    let user_id = claims.user_id()?;
    let user = state
        .db
        .call_domain(move |conn| Ok(db::find_user_by_id(conn, user_id)?))
        .await?
        .ok_or_else(|| {
            EasyRemoteError::new(ErrorCode::AuthTokenInvalid, "unknown token subject")
        })?;
    Ok(AuthContext { user, device: None })
}

/// Verify that a raw device token belongs to the claimed device.
pub async fn verify_device_token(
    state: &AppState,
    device_id: er_core::ids::DeviceId,
    raw_token: &str,
) -> Result<DeviceRecord> {
    let token_hash = device_token_hash(raw_token);
    let device = state
        .db
        .call_domain(move |conn| Ok(db::find_device_by_token_hash(conn, &token_hash)?))
        .await?
        .ok_or_else(|| EasyRemoteError::new(ErrorCode::AuthTokenInvalid, "unknown device token"))?;
    if device.id != device_id {
        return Err(EasyRemoteError::new(
            ErrorCode::AuthTokenInvalid,
            "device token does not match the claimed device",
        ));
    }
    if device.revoked {
        return Err(EasyRemoteError::new(
            ErrorCode::DeviceRevoked,
            "device token was revoked",
        ));
    }
    Ok(device)
}

/// Convert a stored user into the wire DTO.
pub fn user_dto(user: &UserRecord) -> UserDto {
    UserDto {
        id: user.id,
        email: user.email.clone(),
        display_name: user.display_name.clone(),
        created_at: user.created_at,
    }
}

/// Issue an access/refresh pair, persisting the refresh token digest.
pub async fn issue_token_pair(
    db: &Db,
    access_secret: &str,
    access_ttl_secs: u64,
    refresh_ttl_secs: u64,
    user: &UserRecord,
    family_id: Option<String>,
    now: i64,
) -> Result<TokenPair> {
    let issued = issue_access_token(access_secret.as_bytes(), user.id, access_ttl_secs, now)?;
    let refresh = generate_refresh_token();
    let family_id = family_id.unwrap_or_else(|| hex::encode(random_bytes(12)));
    let record = RefreshRecord {
        jti: refresh.jti.clone(),
        user_id: user.id,
        family_id,
        token_hash: refresh.token_hash.clone(),
        issued_at: now,
        expires_at: now.saturating_add(secs_to_ms(refresh_ttl_secs)),
        used_at: None,
        revoked: false,
    };
    db.call_domain(move |conn| Ok(db::insert_refresh(conn, &record)?))
        .await?;
    Ok(TokenPair {
        access_token: issued.token,
        refresh_token: refresh.raw,
        expires_in: access_ttl_secs,
        refresh_expires_in: refresh_ttl_secs,
        user: user_dto(user),
    })
}

/// Rotate a refresh token. Reuse of a consumed token revokes the whole family
/// and fails with AuthRefreshReuse.
pub async fn rotate_refresh_token(
    db: &Db,
    access_secret: &str,
    access_ttl_secs: u64,
    refresh_ttl_secs: u64,
    raw_token: &str,
    now: i64,
) -> Result<(TokenPair, UserRecord)> {
    let jti = parse_refresh_token(raw_token)?;
    let lookup = jti.clone();
    let record = db
        .call_domain(move |conn| Ok(db::find_refresh(conn, &lookup)?))
        .await?
        .ok_or_else(|| {
            EasyRemoteError::new(ErrorCode::AuthTokenInvalid, "unknown refresh token")
        })?;
    if !refresh_token_matches(&record.token_hash, raw_token) {
        return Err(EasyRemoteError::new(
            ErrorCode::AuthTokenInvalid,
            "refresh token mismatch",
        ));
    }
    if record.revoked || record.used_at.is_some() {
        let family = record.family_id.clone();
        db.call_domain(move |conn| Ok(db::revoke_family(conn, &family)?))
            .await?;
        tracing::warn!(user_id = %record.user_id, family = %record.family_id, "refresh token reuse detected");
        return Err(EasyRemoteError::new(
            ErrorCode::AuthRefreshReuse,
            "refresh token was already used; the session family has been revoked",
        ));
    }
    if record.expires_at <= now {
        let revoked = record.jti.clone();
        db.call_domain(move |conn| Ok(db::revoke_refresh(conn, &revoked)?))
            .await?;
        return Err(EasyRemoteError::new(
            ErrorCode::AuthTokenExpired,
            "refresh token expired",
        ));
    }
    let used_jti = record.jti.clone();
    let marked = db
        .call_domain(move |conn| Ok(db::mark_refresh_used(conn, &used_jti, now)?))
        .await?;
    if marked == 0 {
        let family = record.family_id.clone();
        db.call_domain(move |conn| Ok(db::revoke_family(conn, &family)?))
            .await?;
        return Err(EasyRemoteError::new(
            ErrorCode::AuthRefreshReuse,
            "refresh token raced with another use",
        ));
    }
    let user_id = record.user_id;
    let user = db
        .call_domain(move |conn| Ok(db::find_user_by_id(conn, user_id)?))
        .await?
        .ok_or_else(|| {
            EasyRemoteError::new(ErrorCode::AuthTokenInvalid, "unknown refresh subject")
        })?;
    let pair = issue_token_pair(
        db,
        access_secret,
        access_ttl_secs,
        refresh_ttl_secs,
        &user,
        Some(record.family_id.clone()),
        now,
    )
    .await?;
    Ok((pair, user))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{self, Db};

    const SECRET: &[u8] = b"unit-test-secret-0123456789";

    fn now() -> i64 {
        now_ms()
    }

    #[test]
    fn access_token_roundtrip() {
        let user = UserId::generate();
        let issued = issue_access_token(SECRET, user, 900, now()).unwrap();
        let claims = verify_access_token(SECRET, &issued.token, now()).unwrap();
        assert_eq!(claims.user_id().unwrap(), user);
        assert_eq!(claims.typ, ACCESS_TOKEN_TYPE);
        assert!(claims.jti.len() >= 16);
        assert_eq!(claims.exp - claims.iat, 900);
    }

    #[test]
    fn access_token_expires() {
        let user = UserId::generate();
        let issued = issue_access_token(SECRET, user, 60, now() - 120_000).unwrap();
        let err = verify_access_token(SECRET, &issued.token, now()).unwrap_err();
        assert_eq!(err.code, ErrorCode::AuthTokenExpired);
    }

    #[test]
    fn access_token_tamper_is_rejected() {
        let user = UserId::generate();
        let issued = issue_access_token(SECRET, user, 900, now()).unwrap();
        let mut segments: Vec<String> = issued.token.split('.').map(str::to_string).collect();
        // Re-sign nothing: flip one payload character and keep the signature.
        let mut payload = segments[1].clone().into_bytes();
        payload[0] = if payload[0] == b'e' { b'f' } else { b'e' };
        segments[1] = String::from_utf8(payload).unwrap();
        let tampered = segments.join(".");
        assert_eq!(
            verify_access_token(SECRET, &tampered, now())
                .unwrap_err()
                .code,
            ErrorCode::AuthTokenInvalid
        );
        assert_eq!(
            verify_access_token(b"other-secret-value-1234", &issued.token, now())
                .unwrap_err()
                .code,
            ErrorCode::AuthTokenInvalid
        );
        assert_eq!(
            verify_access_token(SECRET, "not-a-token", now())
                .unwrap_err()
                .code,
            ErrorCode::AuthTokenInvalid
        );
    }

    #[test]
    fn wrong_token_type_is_rejected() {
        let user = UserId::generate();
        let mut issued = issue_access_token(SECRET, user, 900, now()).unwrap();
        issued.claims.typ = "refresh".into();
        let payload = serde_json::to_vec(&issued.claims).unwrap();
        let input = format!(
            "{}.{}",
            b64url_encode(JWT_HEADER_JSON.as_bytes()),
            b64url_encode(&payload)
        );
        let signature = hmac_sha256(SECRET, input.as_bytes());
        let token = format!("{input}.{}", b64url_encode(&signature));
        assert_eq!(
            verify_access_token(SECRET, &token, now()).unwrap_err().code,
            ErrorCode::AuthTokenInvalid
        );
    }

    #[test]
    fn password_hash_verifies_and_rejects() {
        let hash = hash_password("correct horse").unwrap();
        assert!(verify_password(&hash, "correct horse"));
        assert!(!verify_password(&hash, "wrong horse"));
        assert!(!verify_password("not-a-phc-string", "anything"));
        assert_ne!(
            hash,
            hash_password("correct horse").unwrap(),
            "salt must differ"
        );
    }

    #[test]
    fn password_and_email_policy() {
        assert!(check_password_policy("12345678").is_ok());
        assert_eq!(
            check_password_policy("short").unwrap_err().code,
            ErrorCode::AuthPasswordPolicy
        );
        assert_eq!(
            check_password_policy("        ").unwrap_err().code,
            ErrorCode::AuthPasswordPolicy
        );
        assert_eq!(
            normalize_email("  Ada@Example.COM ").unwrap(),
            "ada@example.com"
        );
        assert!(normalize_email("nope").is_err());
        assert!(normalize_email("a@b").is_err());
        assert!(normalize_email("a@b.").is_err());
        assert!(normalize_email("a@b@c.com").is_err());
        assert_eq!(normalize_display_name("  Ada  ").unwrap(), "Ada");
        assert!(normalize_display_name("   ").is_err());
    }

    #[test]
    fn refresh_token_shape_and_matching() {
        let generated = generate_refresh_token();
        assert!(generated.raw.starts_with("rt_"));
        let jti = parse_refresh_token(&generated.raw).unwrap();
        assert_eq!(jti, generated.jti);
        assert!(refresh_token_matches(&generated.token_hash, &generated.raw));
        assert!(!refresh_token_matches(&generated.token_hash, "rt_bad_bad"));
        assert!(parse_refresh_token("rt_short_secret").is_err());
        assert!(parse_refresh_token("nope").is_err());
    }

    #[test]
    fn device_tokens_are_hashed() {
        let (raw, hash) = generate_device_token();
        assert!(raw.starts_with("erd_"));
        assert_eq!(device_token_hash(&raw), hash);
        assert_ne!(raw, hash);
    }

    #[tokio::test]
    async fn refresh_rotation_and_reuse_detection() {
        let db = Db::open_in_memory().unwrap();
        let user = UserRecord {
            id: UserId::generate(),
            email: "r@example.com".into(),
            display_name: "R".into(),
            password_hash: "x".into(),
            created_at: now(),
        };
        let user_clone = user.clone();
        db.call_domain(move |conn| Ok(db::insert_user(conn, &user_clone)?))
            .await
            .unwrap();
        let first = issue_token_pair(&db, "secret-0123456789", 900, 86_400, &user, None, now())
            .await
            .unwrap();
        let (second, _) = rotate_refresh_token(
            &db,
            "secret-0123456789",
            900,
            86_400,
            &first.refresh_token,
            now(),
        )
        .await
        .unwrap();
        assert_ne!(first.refresh_token, second.refresh_token);
        // Replaying the consumed token must fail and revoke the family.
        let err = rotate_refresh_token(
            &db,
            "secret-0123456789",
            900,
            86_400,
            &first.refresh_token,
            now(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::AuthRefreshReuse);
        let err = rotate_refresh_token(
            &db,
            "secret-0123456789",
            900,
            86_400,
            &second.refresh_token,
            now(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::AuthRefreshReuse);
    }
}
