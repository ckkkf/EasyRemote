//! 文件传输（P9-T4）：断点续传 + 沙箱落盘 + 大小上限。
//!
//! 三条铁律：
//! 1. **发送端不能指定落盘路径**：只给文件名，路径由接收端在沙箱里拼；
//! 2. **文件名必须过白名单**：`..`、绝对路径、Windows 设备名、符号链接一律拒；
//! 3. **分片必须按 offset 顺序**：乱序或跳号直接 409，避免拼出坏文件。
//!
//! 断点续传靠「客户端先问 offset」：`POST /v1/files` 返回已收到的字节数，客户端从那继续。

use crate::{authenticate, DataState};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path as FsPath, PathBuf};
use std::sync::Mutex;

/// 一次传输的元数据。
#[derive(Debug, Clone)]
pub struct Transfer {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub received: u64,
    pub session: String,
    /// 发送端声明的摘要；完成时比对。
    pub sha256: Option<String>,
}

/// 传输登记表 + 沙箱根目录。
#[derive(Clone)]
pub struct FileStore {
    root: PathBuf,
    transfers: std::sync::Arc<Mutex<HashMap<String, Transfer>>>,
}

impl FileStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            transfers: std::sync::Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 传输临时文件的落盘路径。
    ///
    /// **安全前提：`id` 必须是 `transfers` 表里的键**——表里只会有 `create`
    /// 用 `Id128::generate()` 生成的 id，而它的编码只含 **小写字母与数字**
    /// （实测形如 `f6yae85ahxmjp62eg2vkxjxw94`，不是十六进制），不含 `/`、`.`、`\`，
    /// 所以这里直接拼路径是安全的。
    ///
    /// 每个调用方都必须**先查表**（`map.get(&id)`）再调这里：
    /// URL 里的 `id` 是攻击者可控的，直接拼会拼出 `../../etc/x.part`。
    /// 也就是说这道防线是「按存在性做白名单」，不是字符串过滤——
    /// 删掉那次查表就等于开了路径穿越。
    fn path_for(&self, id: &str) -> PathBuf {
        self.root.join(format!("{id}.part"))
    }
}

/// 创建传输的请求。
#[derive(Debug, Deserialize)]
pub struct CreateTransfer {
    pub name: String,
    pub size: u64,
    /// 发送端声明的 SHA-256（64 位小写十六进制）；为空则不校验。
    #[serde(default)]
    pub sha256: Option<String>,
}

/// 创建传输的响应（`offset` 支持断点续传）。
#[derive(Debug, Serialize, Deserialize)]
pub struct TransferStatus {
    pub transfer_id: String,
    pub received: u64,
    pub size: u64,
    pub done: bool,
}

#[derive(Debug, Deserialize)]
pub struct OffsetQuery {
    pub offset: u64,
}

/// 文件名校验：复用 er-files 的引擎（P9-T3）。
///
/// 分隔符、`..`、绝对路径、Windows 设备名、NUL 都在那里处理；这里只把它的错误
/// 折叠成 HTTP 层要的短文案——不重写一遍规则（R1）。
pub fn safe_file_name(raw: &str) -> Result<String, &'static str> {
    er_files::path::sanitize_file_name(raw).map_err(|_| "unsafe file name")
}

/// 文件方向的权限判定。
///
/// * `files: false` → 这个会话根本不能传文件；
/// * `files_write: false` → 主控端只能**下载**，不能上传。
///
/// 返回 `Err` 时给 403——不静默放行，也不假装「传输不存在」。
fn check_file_permission(
    caller: &crate::Caller,
    uploading: bool,
) -> std::result::Result<(), (StatusCode, &'static str)> {
    if !caller.permissions.files {
        return Err((
            StatusCode::FORBIDDEN,
            "files are not granted to this session",
        ));
    }
    if uploading && caller.is_controller && !caller.permissions.files_write {
        return Err((
            StatusCode::FORBIDDEN,
            "this session may only download files from the host",
        ));
    }
    Ok(())
}
/// 创建（或续传）一次传输。
pub async fn create(
    State(state): State<DataState>,
    headers: HeaderMap,
    Json(body): Json<CreateTransfer>,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(caller) => caller,
        Err((status, message)) => return (status, message).into_response(),
    };
    if let Err((status, message)) = check_file_permission(&caller, true) {
        return (status, message).into_response();
    }
    let Ok(name) = safe_file_name(&body.name) else {
        state.audit(crate::FileAuditEvent {
            session: caller.session.to_string(),
            action: "reject",
            name: body.name.chars().take(120).collect(),
            size: body.size,
            result: "unsafe file name".to_string(),
        });
        return (StatusCode::BAD_REQUEST, "unsafe file name").into_response();
    };
    if body.size > state.limits.max_file_bytes {
        return (StatusCode::PAYLOAD_TOO_LARGE, "file exceeds the limit").into_response();
    }
    let Some(store) = state.files.as_ref() else {
        return (StatusCode::NOT_IMPLEMENTED, "file transfer is disabled").into_response();
    };

    let id = er_core::ids::Id128::generate()
        .encode()
        .to_ascii_lowercase();
    // 摘要格式不对直接拒：等传完再说「摘要不合法」是浪费用户带宽。
    if let Some(digest) = body.sha256.as_deref() {
        if !er_files::hash::is_sha256_hex(digest) {
            return (
                StatusCode::BAD_REQUEST,
                "sha256 must be 64 lowercase hex characters",
            )
                .into_response();
        }
    }
    let transfer = Transfer {
        id: id.clone(),
        name,
        size: body.size,
        received: 0,
        session: caller.session.to_string(),
        sha256: body.sha256.clone(),
    };
    if let Ok(mut map) = store.transfers.lock() {
        map.insert(id.clone(), transfer.clone());
    }
    state.audit(crate::FileAuditEvent {
        session: caller.session.to_string(),
        action: "upload",
        name: transfer.name.clone(),
        size: transfer.size,
        result: "started".to_string(),
    });
    Json(TransferStatus {
        transfer_id: id,
        received: 0,
        size: transfer.size,
        done: false,
    })
    .into_response()
}

/// 追加一片数据；offset 必须等于已收到的字节数。
pub async fn append(
    State(state): State<DataState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<OffsetQuery>,
    chunk: axum::body::Bytes,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(caller) => caller,
        Err((status, message)) => return (status, message).into_response(),
    };
    if let Err((status, message)) = check_file_permission(&caller, true) {
        return (status, message).into_response();
    }
    let Some(store) = state.files.as_ref() else {
        return (StatusCode::NOT_IMPLEMENTED, "file transfer is disabled").into_response();
    };
    let transfer = {
        let Ok(map) = store.transfers.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "store unavailable").into_response();
        };
        match map.get(&id) {
            Some(transfer) if transfer.session == caller.session.to_string() => transfer.clone(),
            // 别人的传输与不存在同一个响应。
            _ => return (StatusCode::NOT_FOUND, "transfer does not exist").into_response(),
        }
    };
    if query.offset != transfer.received {
        return (
            StatusCode::CONFLICT,
            "offset does not match the received bytes",
        )
            .into_response();
    }
    if transfer.received + chunk.len() as u64 > transfer.size {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            "chunk exceeds the declared size",
        )
            .into_response();
    }

    let path = store.path_for(&id);
    let write_result = (|| -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        file.write_all(&chunk)?;
        Ok(())
    })();
    if write_result.is_err() {
        return (StatusCode::INTERNAL_SERVER_ERROR, "cannot write the chunk").into_response();
    }

    let mut done = false;
    if let Ok(mut map) = store.transfers.lock() {
        if let Some(entry) = map.get_mut(&id) {
            entry.received += chunk.len() as u64;
            done = entry.received == entry.size;
        }
    }

    // 传完立刻校验摘要（P9-T3 复用 er-files 的 hash 引擎）：不匹配就删文件并报错。
    if done {
        if let Some(expected) = transfer.sha256.clone() {
            match digest_of(&path) {
                Ok(actual) if actual == expected => {}
                _ => {
                    let _ = std::fs::remove_file(&path);
                    if let Ok(mut map) = store.transfers.lock() {
                        map.remove(&id);
                    }
                    return (
                        StatusCode::BAD_REQUEST,
                        "sha256 mismatch; the file was discarded",
                    )
                        .into_response();
                }
            }
        }
    }
    Json(TransferStatus {
        transfer_id: id,
        received: transfer.received + chunk.len() as u64,
        size: transfer.size,
        done,
    })
    .into_response()
}

/// 查询进度（断点续传靠它拿 offset）。
pub async fn status(
    State(state): State<DataState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(caller) => caller,
        Err((status, message)) => return (status, message).into_response(),
    };
    if let Err((status, message)) = check_file_permission(&caller, false) {
        return (status, message).into_response();
    }
    let Some(store) = state.files.as_ref() else {
        return (StatusCode::NOT_IMPLEMENTED, "file transfer is disabled").into_response();
    };
    let Ok(map) = store.transfers.lock() else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "store unavailable").into_response();
    };
    match map.get(&id) {
        Some(transfer) if transfer.session == caller.session.to_string() => Json(TransferStatus {
            transfer_id: id,
            received: transfer.received,
            size: transfer.size,
            done: transfer.received == transfer.size,
        })
        .into_response(),
        _ => (StatusCode::NOT_FOUND, "transfer does not exist").into_response(),
    }
}

/// 取消并删除半成品。
pub async fn cancel(
    State(state): State<DataState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(caller) => caller,
        Err((status, message)) => return (status, message).into_response(),
    };
    if let Err((status, message)) = check_file_permission(&caller, false) {
        return (status, message).into_response();
    }
    let Some(store) = state.files.as_ref() else {
        return (StatusCode::NOT_IMPLEMENTED, "file transfer is disabled").into_response();
    };
    let removed = {
        let Ok(mut map) = store.transfers.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "store unavailable").into_response();
        };
        match map.get(&id) {
            Some(transfer) if transfer.session == caller.session.to_string() => map.remove(&id),
            _ => None,
        }
    };
    if removed.is_none() {
        return (StatusCode::NOT_FOUND, "transfer does not exist").into_response();
    }
    let _ = std::fs::remove_file(store.path_for(&id));
    if let Some(transfer) = removed {
        state.audit(crate::FileAuditEvent {
            session: caller.session.to_string(),
            action: "cancel",
            name: transfer.name,
            size: transfer.size,
            result: "cancelled".to_string(),
        });
    }
    StatusCode::NO_CONTENT.into_response()
}

/// 计算文件摘要（复用 er-files 的 hash 引擎）。
fn digest_of(path: &FsPath) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut hasher = Sha256::new();
    let mut file = std::fs::File::open(path)?;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(er_files::hash::live_digest(&hasher))
}

/// 沙箱根目录下的相对路径（测试与诊断用）。
pub fn sandbox_path(root: &FsPath, id: &str) -> PathBuf {
    root.join(format!("{id}.part"))
}

#[cfg(test)]
mod tests;
