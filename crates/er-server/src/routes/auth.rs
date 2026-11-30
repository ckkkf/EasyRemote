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
use crate::{captcha, ratelimit, redis_keys};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use er_core::error::ErrorCode;
use er_proto::api::{
    CaptchaDto, ChangePasswordRequest, LoginRequest, RefreshRequest, RegisterRequest, TokenPair,
    UserDto,
};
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
    pub revoked: u64,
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

/// 下发图形验证码：PNG 内联在 JSON 里，一次请求拿到图与 id。
///
/// IP 维度限流，防止脚本刷图（R4.4）。
pub async fn captcha(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<CaptchaDto>> {
    let ip = client_addr(&headers).unwrap_or_else(|| "unknown".to_string());
    ratelimit::hit(
        &state,
        &redis_keys::ratelimit_captcha_ip(&ip),
        state.config.captcha_rate_limit,
        std::time::Duration::from_secs(60),
    )
    .await?;
    Ok(Json(captcha::issue(&state).await?))
}

/// 按配置校验验证码；缺失与错误走同一个错误码。
async fn require_captcha(
    state: &AppState,
    captcha_id: Option<&str>,
    captcha_code: Option<&str>,
) -> ApiResult<()> {
    if !state.config.captcha_required {
        return Ok(());
    }
    let (Some(id), Some(code)) = (captcha_id, captcha_code) else {
        return Err(ApiError::new(
            ErrorCode::AuthCaptchaInvalid,
            "captcha is required",
        ));
    };
    captcha::verify(state, id, code).await?;
    Ok(())
}

/// Create an account and return the first token pair.
/// 决定新账号的用户名：显式指定就校验唯一，否则由邮箱派生并加随机后缀。
///
/// 冲突上限 5 次：随机后缀是 2 字节（65536 种），连续 5 次撞车只可能是邮箱被大量注册，
/// 这时报错比无限重试更诚实。
async fn resolve_username(
    state: &AppState,
    requested: Option<&str>,
    email: &str,
) -> ApiResult<String> {
    if let Some(raw) = requested {
        let name = auth::normalize_username(raw)?;
        if db::find_user_by_username(state.db.pool(), &name)
            .await?
            .is_some()
        {
            return Err(ApiError::new(
                ErrorCode::AuthUsernameTaken,
                "username is already taken",
            ));
        }
        return Ok(name);
    }
    let base = auth::username_from_email(email);
    let mut candidate = base.clone();
    for _ in 0..5 {
        if db::find_user_by_username(state.db.pool(), &candidate)
            .await?
            .is_none()
        {
            return Ok(candidate);
        }
        let suffix = hex::encode(crate::util::random_bytes(2));
        candidate = format!("{base}_{suffix}");
    }
    Err(ApiError::new(
        ErrorCode::AuthUsernameTaken,
        "cannot allocate a username for this email",
    ))
}

pub async fn register(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<TokenPair>)> {
    let request: RegisterRequest = parse_body(&body)?;
    require_captcha(
        &state,
        request.captcha_id.as_deref(),
        request.captcha_code.as_deref(),
    )
    .await?;
    let email = normalize_email(&request.email)?;
    let display_name = normalize_display_name(&request.display_name)?;
    check_password_policy(&request.password)?;
    let username = resolve_username(&state, request.username.as_deref(), &email).await?;
    let password_hash = hash_password_async(request.password).await?;
    let now = now_ms();
    let user = UserRecord {
        id: er_core::ids::UserId::generate(),
        email: email.clone(),
        username,
        display_name,
        password_hash,
        status: "active".to_string(),
        created_at: now,
    };
    let stored = user.clone();
    db::insert_user(state.db.pool(), &stored).await?;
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

/// 按标识查账号：邮箱或用户名。
///
/// 格式不合法（例如 `a@` 这种半截邮箱）**不报格式错**，而是当成「查不到」，
/// 让登录失败路径与「账号不存在」完全一致（防枚举，R4.4）。
async fn lookup_by_identifier(
    state: &AppState,
    identifier: &str,
) -> ApiResult<Option<db::UserRecord>> {
    if identifier.contains('@') {
        match normalize_email(identifier) {
            Ok(email) => Ok(db::find_user_by_identifier(state.db.pool(), &email).await?),
            Err(_) => Ok(None),
        }
    } else {
        Ok(db::find_user_by_identifier(state.db.pool(), identifier).await?)
    }
}

/// 双维度限流：IP 与账号各记一次，任一超限直接 429（ER-1005）。
///
/// 只按 IP 限流挡不住「换 IP 打同一账号」，只按账号限流挡不住「一个 IP 撞库」，
/// 所以两条都要记。
async fn enforce_login_rate_limit(
    state: &AppState,
    headers: &HeaderMap,
    identifier: &str,
) -> ApiResult<()> {
    let window = std::time::Duration::from_secs(state.config.login_rate_window_secs);
    let ip = client_addr(headers).unwrap_or_else(|| "unknown".to_string());
    ratelimit::hit(
        state,
        &redis_keys::ratelimit_login_ip(&ip),
        state.config.login_rate_limit,
        window,
    )
    .await?;
    ratelimit::hit(
        state,
        &redis_keys::ratelimit_login_account(identifier),
        state.config.login_rate_limit,
        window,
    )
    .await?;
    Ok(())
}

/// Exchange credentials for a token pair.
pub async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<TokenPair>> {
    let request: LoginRequest = parse_body(&body)?;
    require_captcha(
        &state,
        request.captcha_id.as_deref(),
        request.captcha_code.as_deref(),
    )
    .await?;
    let identifier = request.identifier.trim().to_ascii_lowercase();
    let user = lookup_by_identifier(&state, &identifier).await?;
    enforce_login_rate_limit(&state, &headers, &identifier).await?;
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
    if user.status == "banned" {
        return Err(ApiError::new(ErrorCode::AuthForbidden, "account is banned"));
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
pub async fn refresh(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<TokenPair>> {
    let request: RefreshRequest = parse_body(&body)?;
    let now = now_ms();
    let (pair, user) = rotate_refresh_token(
        &state.db,
        &state.config.jwt_secret,
        state.config.access_token_ttl,
        state.config.refresh_token_ttl,
        &request.refresh_token,
        now,
    )
    .await?;
    // 文档 §4.1 把 `auth.refresh` 列为审计动作，但这里从来没写过——
    // 换令牌是攻击者拿到 refresh token 之后**必做**的一步，没有审计就没有痕迹。
    record_audit(
        &state,
        audit_action::AUTH_REFRESH,
        Some(user.id),
        None,
        None,
        None,
        client_addr(&headers),
    )
    .await;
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
        db::revoke_refresh(state.db.pool(), &jti).await?
    } else {
        let user_id = auth.user.id;
        db::revoke_user_refresh(state.db.pool(), user_id).await?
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

/// 改密（G34）：验旧口令 → 写新哈希 → **撤销该账号全部 refresh token**。
///
/// 为什么改密要撤令牌：改密最常见的触发场景是「怀疑账号被人用了」，
/// 这时候如果旧会话还能继续刷新，改密就等于没改。
/// access token 是短期 JWT，不做黑名单（那要额外的 Redis 表），到期自然失效。
pub async fn change_password(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<StatusCode> {
    // 先鉴权再解析请求体：反过来的话，未认证的调用方能靠 400/422 的差异
    // 探出端点存在并猜出字段（鉴权矩阵用例会抓这个）。
    let auth = auth::authenticate(&state, &headers).await?;
    let request: ChangePasswordRequest = parse_body(&body)?;

    // 旧口令不对：走与登录失败同一个错误码，避免用改密接口探测口令。
    if !auth::verify_password_async(
        auth.user.password_hash.clone(),
        request.current_password.clone(),
    )
    .await
    {
        return Err(ApiError::new(
            ErrorCode::AuthInvalidCredentials,
            "当前密码不正确",
        ));
    }
    auth::check_password_policy(&request.new_password)?;
    if request.new_password == request.current_password {
        return Err(ApiError::new(
            ErrorCode::RequestInvalid,
            "新密码不能与当前密码相同",
        ));
    }

    let hash = auth::hash_password_async(request.new_password).await?;
    let changed = db::update_password_hash(state.db.pool(), auth.user.id, &hash).await?;
    if changed == 0 {
        return Err(ApiError::new(
            ErrorCode::AuthTokenInvalid,
            "账号状态已变化，请重新登录",
        ));
    }
    let revoked = db::revoke_user_refresh(state.db.pool(), auth.user.id).await?;

    record_audit(
        &state,
        audit_action::AUTH_PASSWORD_CHANGE,
        Some(auth.user.id),
        None,
        Some(format!("revoked_refresh={revoked}")),
        None,
        crate::routes::client_addr(&headers),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}
