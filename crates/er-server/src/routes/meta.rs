//! Health, version and runtime configuration endpoints.

use crate::error::ApiResult;
use crate::state::AppState;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::Json;
use er_core::config::{ClipboardConfig, FileConfig};
use er_core::version::{APP_VERSION, PROTOCOL_VERSION};
use er_proto::api::{
    BootstrapDto, BootstrapFeatures, ClientBootstrapDto, EntitlementsDto, NetworkBootstrapDto,
    NetworkRotateDto, StreamingTemplateDto,
};
use er_proto::api::{HealthDto, RuntimeConfigDto, VersionDto};

/// 存活 + 数据库就绪。
///
/// 数据库不可用时返回 **503**（不是 200 带 degraded）：负载均衡和 k8s 探针只看状态码，
/// 返回 200 等于把坏实例留在池子里。响应体仍然只有状态字段，不带内部错误（R5）。
pub async fn healthz(State(state): State<AppState>) -> (StatusCode, Json<HealthDto>) {
    let database = match state.db.ping().await {
        Ok(()) => "ok".to_string(),
        Err(err) => {
            tracing::error!(error = %err, "health check database failure");
            "unavailable".to_string()
        }
    };
    let ready = database == "ok";
    let status = if ready { "ok" } else { "degraded" };
    let code = if ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        code,
        Json(HealthDto {
            status: status.to_string(),
            version: APP_VERSION.to_string(),
            uptime_secs: state.uptime_secs(),
            database,
        }),
    )
}

/// 客户端启动聚合下发（P4-T6）：版本、pin、开关、入网配置、串流模板、权益位。
///
/// 需要鉴权：权益位与虚拟 IP 是按账号/设备算的。用户令牌与设备令牌都能调。
pub async fn client_bootstrap(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
) -> ApiResult<Json<ClientBootstrapDto>> {
    let auth_ctx = crate::auth::authenticate(&state, &headers).await?;
    let network = crate::network::ensure_network(&state, auth_ctx.user.id).await?;
    let network_secret = crate::network::plaintext_secret(&state, &network)?;
    let entitlements = crate::db::find_entitlements(state.db.pool(), auth_ctx.user.id)
        .await?
        .map(|row| EntitlementsDto {
            plan: row.plan,
            max_height: row.max_height,
            max_fps: row.max_fps,
            max_kbps: row.max_kbps,
        })
        .unwrap_or(EntitlementsDto {
            plan: "free".to_string(),
            max_height: 1080,
            max_fps: 60,
            max_kbps: 12_000,
        });
    Ok(Json(ClientBootstrapDto {
        api_version: env!("CARGO_PKG_VERSION").to_string(),
        min_client_version: state.config.min_client_version.clone(),
        tls_pins: state.config.tls_pins.clone(),
        update_url: state.config.update_url.clone(),
        features: BootstrapFeatures {
            unattended_allowed: state.config.unattended_allowed,
            captcha_required: state.config.captcha_required,
            require_approval: state.config.require_approval,
            require_signature: state.config.require_signature,
        },
        network: NetworkBootstrapDto {
            network_name: network.network_name.clone(),
            peers: state.config.easytier_peers.clone(),
            virtual_ip: auth_ctx
                .device
                .as_ref()
                .and_then(|device| device.virtual_ip.clone()),
            secret: network_secret,
            cidr: network.cidr.clone(),
            mtu: state.config.mesh_mtu,
            version: network.version,
        },
        streaming: StreamingTemplateDto {
            port: state.config.gamestream_port,
            fps: 60,
            height: 1080,
            codec: "h264".to_string(),
        },
        entitlements,
    }))
}
/// 轮换账号网络密钥（P5-T2）：版本 +1，并把该账号所有在线设备踢下线，
/// 让它们重新 bootstrap 拿到新密钥。
pub async fn rotate(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
) -> ApiResult<Json<NetworkRotateDto>> {
    let auth_ctx = crate::auth::authenticate(&state, &headers).await?;
    let record = crate::network::rotate(&state, auth_ctx.user.id).await?;
    state
        .broadcast_to_user(
            auth_ctx.user.id,
            &er_proto::control::SignalServerToClient::Kicked {
                reason: "network secret was rotated; bootstrap again".to_string(),
            },
            None,
        )
        .await;
    crate::service::record_audit(
        &state,
        crate::service::audit_action::NETWORK_ROTATE,
        Some(auth_ctx.user.id),
        None,
        Some(record.network_name.clone()),
        Some(format!("version={}", record.version)),
        crate::routes::client_addr(&headers),
    )
    .await;
    Ok(Json(NetworkRotateDto {
        version: record.version,
        rotated_at: record.rotated_at.unwrap_or_else(crate::util::now_ms),
    }))
}
/// 客户端启动引导：版本门禁、证书 pin、升级入口（公开接口）。
pub async fn bootstrap(State(state): State<AppState>) -> Json<BootstrapDto> {
    Json(BootstrapDto {
        api_version: env!("CARGO_PKG_VERSION").to_string(),
        min_client_version: state.config.min_client_version.clone(),
        tls_pins: state.config.tls_pins.clone(),
        update_url: state.config.update_url.clone(),
    })
}

/// Prometheus 文本格式的运行指标。
pub async fn metrics(State(state): State<AppState>) -> axum::response::Response {
    use axum::response::IntoResponse;
    let body = crate::metrics::render(&state).await;
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        body,
    )
        .into_response()
}

/// 运营开关（P10-T2）：目前只有 unattended_allowed。
pub async fn set_switch(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<axum::http::StatusCode> {
    use crate::error::{parse_body, ApiError};
    use er_core::error::ErrorCode;
    let raw = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or_else(|| ApiError::new(ErrorCode::AuthForbidden, "admin token is required"))?;
    let claims = crate::admin::verify(&state.config, raw)?;
    let request: SwitchRequest = parse_body(&body)?;
    if request.name != "unattended_allowed" {
        return Err(ApiError::new(ErrorCode::RequestInvalid, "unknown switch"));
    }
    // 对外统一叫 unattended_allowed；实际写入的键名由配置决定（多环境隔离）。
    let key_name = if request.name == "unattended_allowed" {
        state.config.unattended_switch.clone()
    } else {
        request.name.clone()
    };
    state.set_switch(&key_name, request.enabled).await?;
    crate::service::record_audit(
        &state,
        crate::service::audit_action::ADMIN_SWITCH,
        None,
        None,
        Some(request.name.clone()),
        Some(format!("enabled={} by={}", request.enabled, claims.sub)),
        crate::routes::client_addr(&headers),
    )
    .await;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

#[derive(Debug, serde::Deserialize)]
pub struct SwitchRequest {
    pub name: String,
    pub enabled: bool,
}

/// 客户端上报安全姿态（P8-T9）。
///
/// 只记「有没有调试器 / 是不是带符号构建」，**不据此阻断**：阻断会误伤开发者，
/// 攻击者也能绕过；上报才能发现「有人在批量调试客户端」。
pub async fn posture(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<StatusCode> {
    use crate::error::parse_body;
    let auth_ctx = crate::auth::authenticate(&state, &headers).await?;
    let device = auth_ctx.require_device()?.clone();
    let request: er_proto::api::PostureRequest = parse_body(&body)?;
    crate::service::record_audit(
        &state,
        crate::service::audit_action::CLIENT_POSTURE,
        Some(device.user_id),
        Some(device.id),
        None,
        Some(format!(
            "debugger={} symbols={}",
            request.debugger_attached, request.debug_symbols
        )),
        crate::routes::client_addr(&headers),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// 更新清单（P10-T6）：按平台 + 当前版本返回，附带灰度与强制标记。
///
/// 设备令牌调它时按设备 id 判灰度；没有设备令牌就按 100% 处理（首装用户不该被灰度卡住）。
pub async fn update(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Query(params): Query<UpdateQuery>,
) -> ApiResult<Json<er_proto::api::UpdateManifestDto>> {
    let platform = params.platform.clone();
    let artifact = crate::db::latest_release(state.db.pool(), &platform)
        .await?
        .ok_or_else(|| {
            crate::error::ApiError::new(
                er_core::error::ErrorCode::DeviceNotFound,
                "no release for this platform",
            )
        })?;

    // 灰度比例与版本下限都来自 version_policy；没有策略就用配置兜底。
    let policy = crate::db::find_version_policy(state.db.pool(), &platform)
        .await
        .ok()
        .flatten();
    let rollout = policy
        .as_ref()
        .map(|row| row.rollout_percent)
        .unwrap_or(100);
    let device = headers
        .get("x-er-device-id")
        .and_then(|value| value.to_str().ok())
        .map(|value| value.to_string());
    let available = match device.as_deref() {
        Some(id) => er_proto::update::in_rollout(id, rollout),
        None => true,
    };

    // 强制更新判定用**策略里的下限**（与 /version 同一来源），没有策略才回退配置。
    let minimum = policy
        .as_ref()
        .map(|row| row.min_supported_version.clone())
        .unwrap_or_else(|| state.config.min_client_version.clone());
    let mandatory = params
        .current
        .as_deref()
        .map(|current| crate::util::version_lt(current, &minimum))
        .unwrap_or(false);

    Ok(Json(er_proto::api::UpdateManifestDto {
        platform: artifact.platform,
        version: artifact.version,
        url: artifact.url,
        sha256: artifact.sha256,
        signature: artifact.signature,
        notes_url: artifact.notes_url,
        available,
        mandatory,
    }))
}

#[derive(Debug, serde::Deserialize)]
pub struct UpdateQuery {
    pub platform: String,
    pub current: Option<String>,
}

/// 发布一个产物（P10-T6）：运营侧签名后写入。
pub async fn publish_release(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<axum::http::StatusCode> {
    use crate::error::{parse_body, ApiError};
    use er_core::error::ErrorCode;
    let raw = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or_else(|| ApiError::new(ErrorCode::AuthForbidden, "admin token is required"))?;
    let claims = crate::admin::verify(&state.config, raw)?;
    let request: PublishReleaseRequest = parse_body(&body)?;
    if crate::util::parse_version(&request.version).is_none() {
        return Err(ApiError::new(
            ErrorCode::RequestInvalid,
            "version must look like x.y.z",
        ));
    }
    if request.sha256.len() != 64 || !request.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ApiError::new(
            ErrorCode::RequestInvalid,
            "sha256 must be 64 hex characters",
        ));
    }
    let record = crate::db::ReleaseArtifactRecord {
        platform: request.platform.clone(),
        version: request.version.clone(),
        url: request.url.clone(),
        sha256: request.sha256.clone(),
        signature: request.signature.clone(),
        notes_url: request.notes_url.clone(),
        published_at: crate::util::now_ms(),
    };
    crate::db::upsert_release(state.db.pool(), &record).await?;
    crate::service::record_audit(
        &state,
        crate::service::audit_action::ADMIN_RELEASE_PUBLISH,
        None,
        None,
        Some(format!("{} {}", request.platform, request.version)),
        Some(format!("by={}", claims.sub)),
        crate::routes::client_addr(&headers),
    )
    .await;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

#[derive(Debug, serde::Deserialize)]
pub struct PublishReleaseRequest {
    pub platform: String,
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub signature: String,
    #[serde(default)]
    pub notes_url: Option<String>,
}

/// 发布版本策略（P10-T5）：写 version_policy 并留审计。
pub async fn publish_version(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<axum::http::StatusCode> {
    use crate::error::{parse_body, ApiError};
    use er_core::error::ErrorCode;
    let raw = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or_else(|| ApiError::new(ErrorCode::AuthForbidden, "admin token is required"))?;
    crate::admin::verify(&state.config, raw)?;
    let request: PublishVersionRequest = parse_body(&body)?;
    // 版本号必须是 x.y.z：客户端拿它做比较，格式错了等于没门禁。
    for value in [&request.min_supported_version, &request.latest_version] {
        if crate::util::parse_version(value).is_none() {
            return Err(ApiError::new(
                ErrorCode::RequestInvalid,
                "versions must look like x.y.z",
            ));
        }
    }
    let record = crate::db::VersionPolicyRecord {
        platform: request.platform.clone(),
        min_supported_version: request.min_supported_version.clone(),
        latest_version: request.latest_version.clone(),
        rollout_percent: request.rollout_percent,
        updated_at: crate::util::now_ms(),
    };
    crate::db::upsert_version_policy(state.db.pool(), &record).await?;
    crate::service::record_audit(
        &state,
        crate::service::audit_action::ADMIN_VERSION_PUBLISH,
        None,
        None,
        Some(format!("{}→{}", request.platform, request.latest_version)),
        Some(format!(
            "min={} rollout={}%",
            request.min_supported_version, request.rollout_percent
        )),
        crate::routes::client_addr(&headers),
    )
    .await;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

#[derive(Debug, serde::Deserialize)]
pub struct PublishVersionRequest {
    pub platform: String,
    pub min_supported_version: String,
    pub latest_version: String,
    #[serde(default = "default_rollout")]
    pub rollout_percent: u8,
}

fn default_rollout() -> u8 {
    100
}

/// Version advertisement for clients and auto-update.
pub async fn version(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Json<VersionDto> {
    // 平台从请求头取；取不到就按兜底行（'*'）处理。
    let platform = headers
        .get("x-er-platform")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("*");
    let policy = crate::db::find_version_policy(state.db.pool(), platform)
        .await
        .ok()
        .flatten();
    Json(VersionDto {
        latest_version: policy
            .as_ref()
            .map(|row| row.latest_version.clone())
            .unwrap_or_else(|| APP_VERSION.to_string()),
        min_supported_version: policy
            .as_ref()
            .map(|row| row.min_supported_version.clone())
            .unwrap_or_else(|| state.config.min_client_version.clone()),
        protocol_version: PROTOCOL_VERSION,
        release_notes_url: "https://example.invalid/easyremote/releases".to_string(),
    })
}

/// Runtime limits the client must respect.
pub async fn config(State(state): State<AppState>) -> Json<RuntimeConfigDto> {
    let clipboard = ClipboardConfig::default();
    let files = FileConfig::default();
    Json(RuntimeConfigDto {
        protocol_version: PROTOCOL_VERSION,
        min_app_version: APP_VERSION.to_string(),
        session_ticket_ttl_secs: state.config.ticket_ttl,
        require_approval: state.config.require_approval,
        relay_enabled: state.config.relay_enabled,
        clipboard_max_bytes: clipboard.max_text_bytes,
        file_chunk_size: files.chunk_size,
        heartbeat_ms: state.config.heartbeat_ms,
    })
}
