//! Authentication endpoints.

use crate::auth::{
    self, check_password_policy, hash_password_async, issue_token_pair, normalize_display_name,
    normalize_email, rotate_refresh_token, verify_password_async,
};
use crate::db::{self, UserRecord};
use crate::error::{parse_body, ApiError, ApiResult};
use crate::routes::client_addr;
use crate::service::{audit_action, record_audit};
use crate::state::AppState;
use crate::util::now_ms;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use er_core::error::{EasyRemoteError, ErrorCode};
use er_proto::api::{LoginRequest, RefreshRequest, RegisterRequest, TokenPair, UserDto};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

/// Optional body for logout; when absent every refresh token is revoked.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct LogoutRequest {
    #[serde(default)]
    pub refresh_token: Option<String>,
}

/// Number of revoked refresh tokens.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogoutResponse {
    pub revoked: usize,
}

fn dummy_hash() -> &'static str {
    static DUMMY: OnceLock<String> = OnceLock::new();
    DUMMY.get_or_init(|| {
        auth::hash_password("easyremote-timing-equalizer").unwrap_or_else(|_| {
            // A fixed valid PHC string keeps the comparison path alive even if
            // the hash call fails; it can never match a real password.
            "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHRzYWx0c2FsdA$YXNkZmFzZGZhc2RmYXNkZmFzZGZhc2RmYXNkZmFzZA"
                .to_string()
        })
    })
}

/// Create an account and return the first token pair.
pub async fn register(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<TokenPair>)> {
    let request: RegisterRequest = parse_body(&body)?;
    let email = normalize_email(&request.email)?;
    let display_name = normalize_display_name(&request.display_name)?;
    check_password_policy(&request.password)?;
    let password_hash = hash_password_async(request.password).await?;
    let now = now_ms();
    let user = UserRecord {
        id: er_core::ids::UserId::generate(),
        email: email.clone(),
        display_name,
        password_hash,
        created_at: now,
    };
    let stored = user.clone();
    state
        .db
        .call_domain(move |conn| Ok(db::insert_user(conn, &stored)?))
        .await?;
    let pair = issue_token_pair(
        &state.db,
        &state.config.jwt_secret,
        state.config.access_token_ttl,
        state.config.refresh_token_ttl,
        &user,
        None,
        now,
    )
    .await?;
    record_audit(
        &state,
        audit_action::AUTH_REGISTER,
        Some(user.id),
        None,
        Some(user.email.clone()),
        None,
        client_addr(&headers),
    )
    .await;
    Ok((StatusCode::CREATED, Json(pair)))
}

/// Exchange credentials for a token pair.
pub async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<TokenPair>> {
    let request: LoginRequest = parse_body(&body)?;
    let email = normalize_email(&request.email).map_err(|_| {
        EasyRemoteError::new(
            ErrorCode::AuthInvalidCredentials,
            "invalid email or password",
        )
    })?;
    let lookup = email.clone();
    let user = state
        .db
        .call_domain(move |conn| Ok(db::find_user_by_email(conn, &lookup)?))
        .await?;
    let (user, password_hash) = match user {
        Some(user) => {
            let hash = user.password_hash.clone();
            (user, hash)
        }
        None => {
            // Equalise timing for unknown accounts.
            let _ = verify_password_async(dummy_hash().to_string(), request.password.clone()).await;
            return Err(ApiError::new(
                ErrorCode::AuthInvalidCredentials,
                "invalid email or password",
            ));
        }
    };
    if !verify_password_async(password_hash, request.password).await {
        return Err(ApiError::new(
            ErrorCode::AuthInvalidCredentials,
            "invalid email or password",
        ));
    }
    let now = now_ms();
    let pair = issue_token_pair(
        &state.db,
        &state.config.jwt_secret,
        state.config.access_token_ttl,
        state.config.refresh_token_ttl,
        &user,
        None,
        now,
    )
    .await?;
    let hint = request
        .device_hint
        .as_deref()
        .map(|value| value.chars().take(64).collect::<String>());
    record_audit(
        &state,
        audit_action::AUTH_LOGIN,
        Some(user.id),
        None,
        Some(user.email.clone()),
        hint,
        client_addr(&headers),
    )
    .await;
    Ok(Json(pair))
}

/// Rotate a refresh token.
pub async fn refresh(State(state): State<AppState>, body: Bytes) -> ApiResult<Json<TokenPair>> {
    let request: RefreshRequest = parse_body(&body)?;
    let now = now_ms();
    let (pair, _user) = rotate_refresh_token(
        &state.db,
        &state.config.jwt_secret,
        state.config.access_token_ttl,
        state.config.refresh_token_ttl,
        &request.refresh_token,
        now,
    )
    .await?;
    Ok(Json(pair))
}

/// Revoke one refresh token, or all of them when none is supplied.
pub async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<LogoutResponse>> {
    let auth = auth::authenticate(&state, &headers).await?;
    let request: Option<LogoutRequest> = if body.is_empty() {
        None
    } else {
        Some(parse_body(&body)?)
    };
    let revoked = if let Some(token) = request.and_then(|value| value.refresh_token) {
        let jti = auth::parse_refresh_token(&token)?;
        state
            .db
            .call_domain(move |conn| Ok(db::revoke_refresh(conn, &jti)?))
            .await?
    } else {
        let user_id = auth.user.id;
        state
            .db
            .call_domain(move |conn| Ok(db::revoke_user_refresh(conn, user_id)?))
            .await?
    };
    record_audit(
        &state,
        audit_action::AUTH_LOGOUT,
        Some(auth.user.id),
        auth.device.as_ref().map(|device| device.id),
        None,
        Some(format!("revoked={revoked}")),
        client_addr(&headers),
    )
    .await;
    Ok(Json(LogoutResponse { revoked }))
}

/// Current user profile.
pub async fn me(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<UserDto>> {
    let auth = auth::authenticate(&state, &headers).await?;
    Ok(Json(auth::user_dto(&auth.user)))
}
