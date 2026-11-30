//! 运行指标（Prometheus 文本格式）。
//!
//! 只暴露计数器与即时探针，**不暴露**任何凭据、设备 ID 或请求内容（R5）。
//! 计数器是进程内的；多副本部署时由 Prometheus 逐副本抓取后聚合。
//!
//! 采集点：
//! * HTTP 状态分布（中间件）
//! * 错误码分布（`ApiError::into_response`）
//! * 即时探针：WS 连接数、DB 池占用、Redis 可用性、活跃会话数、uptime

use crate::state::AppState;
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

static REQUEST_STATUS: OnceLock<Mutex<BTreeMap<u16, u64>>> = OnceLock::new();
static ERROR_CODES: OnceLock<Mutex<BTreeMap<String, u64>>> = OnceLock::new();
static PATH_KINDS: OnceLock<Mutex<BTreeMap<String, u64>>> = OnceLock::new();

fn status_map() -> &'static Mutex<BTreeMap<u16, u64>> {
    REQUEST_STATUS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn error_map() -> &'static Mutex<BTreeMap<String, u64>> {
    ERROR_CODES.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// 记录一次 HTTP 响应状态。
pub fn record_status(status: u16) {
    if let Ok(mut map) = status_map().lock() {
        *map.entry(status).or_insert(0) += 1;
    }
}

fn path_map() -> &'static Mutex<BTreeMap<String, u64>> {
    PATH_KINDS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// 记录一次选路结果（P5-T8）：direct / relay。
pub fn record_path_kind(kind: &str) {
    if let Ok(mut map) = path_map().lock() {
        *map.entry(kind.to_string()).or_insert(0) += 1;
    }
}

/// 记录一次业务错误码（`ER-xxxx`）。
pub fn record_error(code: &str) {
    if let Ok(mut map) = error_map().lock() {
        *map.entry(code.to_string()).or_insert(0) += 1;
    }
}

/// 渲染 Prometheus 文本格式。
pub async fn render(state: &AppState) -> String {
    let mut out = String::with_capacity(1024);
    let gauge = |out: &mut String, name: &str, help: &str, value: String| {
        out.push_str(&format!(
            "# HELP {name} {help}\n# TYPE {name} gauge\n{name} {value}\n"
        ));
    };

    gauge(
        &mut out,
        "er_uptime_seconds",
        "Process uptime in seconds",
        state.uptime_secs().to_string(),
    );
    gauge(
        &mut out,
        "er_ws_connections",
        "WebSocket connections held by this replica",
        state.hub.online_count().to_string(),
    );
    let pool = state.db.pool();
    gauge(
        &mut out,
        "er_db_pool_connections",
        "Postgres pool connections currently open",
        pool.size().to_string(),
    );
    gauge(
        &mut out,
        "er_db_pool_idle",
        "Postgres pool idle connections",
        pool.num_idle().to_string(),
    );
    let redis_up = state.redis.ping().await.is_ok();
    gauge(
        &mut out,
        "er_redis_up",
        "1 when the Redis probe succeeded",
        if redis_up { "1" } else { "0" }.to_string(),
    );
    if let Ok(count) = crate::db::count_active_sessions(pool).await {
        gauge(
            &mut out,
            "er_sessions_active",
            "Sessions in pending/approved/active state",
            count.to_string(),
        );
    }

    out.push_str("# HELP er_http_requests_total HTTP responses by status\n# TYPE er_http_requests_total counter\n");
    if let Ok(map) = status_map().lock() {
        for (status, count) in map.iter() {
            out.push_str(&format!(
                "er_http_requests_total{{status=\"{status}\"}} {count}\n"
            ));
        }
    }
    out.push_str(
        "# HELP er_errors_total Business errors by ER code\n# TYPE er_errors_total counter\n",
    );
    if let Ok(map) = error_map().lock() {
        for (code, count) in map.iter() {
            out.push_str(&format!("er_errors_total{{code=\"{code}\"}} {count}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_accumulate() {
        record_status(200);
        record_status(200);
        record_status(404);
        record_error("ER-2001");
        let statuses = status_map().lock().unwrap();
        assert!(*statuses.get(&200).unwrap() >= 2);
        drop(statuses);
        let errors = error_map().lock().unwrap();
        assert!(*errors.get("ER-2001").unwrap() >= 1);
    }
}
