# 服务端架构（er-server）

> 上游文档：[总体架构](overview.md)（第 3 节控制面/数据面边界、4.2 的 ①③④⑤⑩）、[安全模型](security.md)（票据与中继信任边界）。
> 本文覆盖 crates/er-server 的模块划分、REST 路由表、WS 信令、SQLite 表结构、会话状态机、中继数据报格式、容量估算与多实例演进。
>
> 核实基准：2026-11-28 工作树。服务端是当前**唯一可以真正运行**的组件（`cargo run -p er-server -- --config <path>`）。

## 目录

- [1. 模块划分](#1-模块划分)
- [2. 启动与依赖装配](#2-启动与依赖装配)
- [3. 配置项（ServerConfig 全字段）](#3-配置项serverconfig-全字段)
- [4. REST 路由表](#4-rest-路由表)
- [5. WebSocket 信令](#5-websocket-信令)
- [6. SQLite 表结构](#6-sqlite-表结构)
- [7. 会话状态机](#7-会话状态机)
- [8. 中继（UDP 数据面）](#8-中继udp-数据面)
- [9. 容量与带宽估算](#9-容量与带宽估算)
- [10. 单机到多实例的演进路径](#10-单机到多实例的演进路径)
- [11. 现状与缺口](#11-现状与缺口)

---

## 1. 模块划分

| 模块 | 文件 | 职责 | 依赖 |
|---|---|---|---|
| `config` | `src/config.rs` | JSON 配置 + `ER_SERVER_*` 环境变量覆盖 + 交叉校验 | er-core |
| `db` | `src/db.rs` | SQLite 连接（单连接 + Mutex）、幂等迁移（`PRAGMA user_version`）、全部查询 | rusqlite |
| `auth` | `src/auth.rs` | Argon2id 口令、HS256 访问令牌、设备令牌（哈希存储）、refresh 轮换与家族撤销、`AuthContext` | argon2、hmac、sha2 |
| `ticket` | `src/ticket.rs` | 会话票据 `st1.*`、中继令牌 `rly1.*`（HMAC-SHA256，常数时间比较） | hmac、subtle |
| `pairing` | `src/pairing.rs` | 6 位配对码生成、加盐 HMAC、尝试次数 | rand、hmac |
| `service` | `src/service.rs` | **会话状态机的唯一实现**：创建/审批/拒绝/结束/候选/中继分配/过期清理 + 审计 | db、ticket、hub、relay |
| `hub` | `src/hub.rs` | 进程内 presence 与信令扇出（每设备一个 unbounded channel） | tokio::sync |
| `routes` | `src/routes/*.rs` | REST 表面（auth/devices/pairings/sessions/meta）+ 路由表 | axum |
| `ws` | `src/ws.rs` | `/api/v1/ws`：升级、`Hello` 认证、信令收发、presence 广播 | axum ws、hub、service |
| `relay` | `src/relay.rs` | UDP 中继：分配表、槽位绑定、转发、统计、过期清理 | tokio::net |
| `state` | `src/state.rs` | `AppState` 装配（config/db/hub/relay/启动时间） | 全部 |
| `util` | `src/util.rs` | base64url、HMAC、常数时间比较、随机串、时间换算 | hmac、rand |
| `error` | `src/error.rs` | `ApiError` → `ErrorBody` + HTTP 状态（来自 `ErrorCode::http_status`） | er-proto |

### 1.1 为什么把状态机放在 `service`

REST 与 WS 都能"审批/拒绝/结束"。如果两处各写一遍，就会出现"REST 审批不广播 `SessionState`"这类不一致。`service.rs` 的模块注释写明：`approve` 无论来自 REST 还是 socket，都走同一条持久化 + 扇出路径。

### 1.2 请求处理链路

```
HTTP 请求
  → axum Router（routes::app）
  → TraceLayer（tower-http，记录 method/path/status/latency）
  → handler
      → auth::authenticate(headers)        // 解析 Bearer，区分"用户令牌"与"设备令牌"
      → service::xxx(…)                    // 业务与状态机
          → db.call_domain(|conn| …)       // spawn_blocking + Mutex<Connection>
          → hub.send(device_id, signal)    // 扇出到 WS 写任务
      → Json<T> / ApiError
```

### 1.3 并发模型

| 资源 | 保护方式 | 影响 |
|---|---|---|
| SQLite | 单个 `Arc<Mutex<Connection>>` + `spawn_blocking` | **所有 DB 操作串行**；这是单机容量的第一瓶颈 |
| 中继分配表 | `Mutex<HashMap<u32, Allocation>>` | 锁只覆盖 map 操作，不跨 await |
| hub | `Mutex<HashMap<DeviceId, ClientEntry>>` | 同上；发送走 unbounded channel，不持锁 |
| 会话过期扫描 | 独立 tokio 任务，30s 一次 | 与请求路径竞争 DB 锁 |

---

## 2. 启动与依赖装配

```
main.rs
 ├─ parse_config_path()          --config/-c，其余参数报 ER-9003
 ├─ ServerConfig::load(path)     JSON → 环境变量覆盖 → validate()
 ├─ logging::init(level,json)
 ├─ AppState::new(config)
 │    ├─ config.validate()
 │    ├─ Db::open(db_path)       建目录、busy_timeout=5s、foreign_keys=ON、WAL（best-effort）、迁移
 │    └─ if relay_enabled { RelayService::bind(relay_bind, ticket_secret) }
 ├─ spawn relay.run()            UDP 收包循环
 ├─ spawn relay.spawn_cleanup()  30s 清理过期分配
 ├─ spawn maintenance            30s：expire_sessions + prune refresh tokens + prune pairings
 ├─ TcpListener::bind(bind)
 ├─ axum::serve(...).with_graceful_shutdown(ctrl_c/SIGTERM)
 └─ 日志：listen/database/relay 三元组
```

启动顺序上的两个硬约束：

1. **配置校验先于任何 I/O**：`jwt_secret`/`ticket_secret` 少于 16 字节直接退出，避免"用弱密钥跑起来"。
2. **中继绑定失败即启动失败**（`ER-3004`）：不允许"控制面起来了但中继是哑的"。

---

## 3. 配置项（ServerConfig 全字段）

配置文件为 JSON，环境变量前缀 `ER_SERVER_`，优先级 **默认值 < 文件 < 环境变量**。`deny_unknown_fields` 生效：写错字段名会启动失败（`ER-9003`）。

| 字段 | 类型 | 默认值 | 校验 | 环境变量 | 说明 |
|---|---|---|---|---|---|
| `bind` | string | `127.0.0.1:8787` | 必须能解析为 SocketAddr | `ER_SERVER_BIND` | HTTP 监听地址 |
| `db_path` | path | `data/easyremote.db` | 非空；`:memory:` 允许（测试） | `ER_SERVER_DB_PATH` | SQLite 文件 |
| `jwt_secret` | string | 空（**必须配置**） | ≥16 字节 | `ER_SERVER_JWT_SECRET` | 访问令牌 HMAC 密钥 |
| `ticket_secret` | string | 空（**必须配置**） | ≥16 字节，且 ≠ `jwt_secret` | `ER_SERVER_TICKET_SECRET` | 会话票据 + 中继令牌 + 配对码盐 |
| `relay_bind` | string | `0.0.0.0:3479` | 必须能解析 | `ER_SERVER_RELAY_BIND` | UDP 中继监听 |
| `relay_endpoint` | string? | `null` | 为空时从绑定地址推导（通配地址→`127.0.0.1:port`） | `ER_SERVER_RELAY_ENDPOINT` | 下发给客户端的可达地址 |
| `relay_enabled` | bool | `true` | — | `ER_SERVER_RELAY_ENABLED` | 关掉则 `/relay` 返回 `ER-3004` |
| `session_ttl` | u64 秒 | `3600` | 30..=604800 | `ER_SERVER_SESSION_TTL` | 会话总寿命 |
| `ticket_ttl` | u64 秒 | `120` | 5..=`session_ttl` | `ER_SERVER_TICKET_TTL` | 票据寿命 |
| `access_token_ttl` | u64 秒 | `900` | 30..=86400 | — | 访问令牌 |
| `refresh_token_ttl` | u64 秒 | `2592000`（30 天） | 60..=31536000 | — | 刷新令牌 |
| `pairing_ttl` | u64 秒 | `300` | 30..=3600 | — | 配对码寿命 |
| `require_approval` | bool | `true` | — | `ER_SERVER_REQUIRE_APPROVAL` | 是否必须人工审批 |
| `relay_allocation_ttl` | u64 秒 | `1800` | 1..=86400 | — | 中继 tag 寿命 |
| `relay_max_kbps` | u32 | `0`（不限） | ≤1000000 | — | **仅下发给客户端，服务端不限速** |
| `heartbeat_ms` | u64 | `15000` | 1000..=120000 | — | 在 `Welcome` 中下发的建议心跳 |
| `log_level` | string | `info` | 非空 | `ER_SERVER_LOG_LEVEL` | tracing filter |
| `log_json` | bool | `false` | — | `ER_SERVER_LOG_JSON` | JSON 日志 |

> 注意：只有上表列出的字段有环境变量入口；`access_token_ttl`/`refresh_token_ttl`/`pairing_ttl`/`relay_allocation_ttl`/`relay_max_kbps`/`heartbeat_ms` **只能写在文件里**（`config.rs::apply_env` 可核对）。容器化时需要挂配置文件或补环境变量支持。

示例配置见 `deploy/server.example.json`（开发用，密钥是明文占位，**不得**用于生产）。

---

## 4. REST 路由表

所有路径以 `/api/v1` 开头；错误体统一为 `ErrorBody{code,message,detail?,request_id?}`；`code` 是 `ErrorCode` 序列化后的 SCREAMING_SNAKE_CASE 名（如 `AUTH_INVALID_CREDENTIALS`），数字编号在 `ErrorCode::number()`。

认证列含义：**无** = 公开；**用户** = `Authorization: Bearer <access_token>`；**设备** = 带设备身份的令牌（`require_device()`）。

| # | 方法 | 路径 | 认证 | 请求 | 成功响应 | 主要错误码 |
|---|---|---|---|---|---|---|
| 1 | GET | `/healthz` | 无 | — | `HealthDto{status,version,uptime_secs,database}` | — |
| 2 | GET | `/version` | 无 | — | `VersionDto{latest_version,min_supported_version,protocol_version,release_notes_url}` | — |
| 3 | GET | `/config` | 无 | — | `RuntimeConfigDto{protocol_version,min_app_version,session_ticket_ttl_secs,require_approval,relay_enabled,clipboard_max_bytes,file_chunk_size,heartbeat_ms}` | — |
| 4 | POST | `/auth/register` | 无 | `RegisterRequest` | 201 `TokenPair` | 1006 策略、1007 邮箱占用、4008 体不合法 |
| 5 | POST | `/auth/login` | 无 | `LoginRequest` | 200 `TokenPair` | 1001 口令错（未知账号也走同一路径以对齐时序） |
| 6 | POST | `/auth/refresh` | 无（body 带 refresh） | `RefreshRequest` | 200 `TokenPair` | 1003 无效、1004 重用（撤销整个家族） |
| 7 | POST | `/auth/logout` | 用户（或设备） | `LogoutRequest?` | 200 `LogoutResponse{revoked}` | 1003 |
| 8 | GET | `/me` | 用户 | — | `UserDto` | 1002/1003 |
| 9 | POST | `/devices` | 用户 | `DeviceRegisterRequest` | 201 `DeviceRegisterResponse{device,device_token}` | 2005 已绑定、4008 |
| 10 | GET | `/devices` | 用户 | — | `Vec<DeviceDto>`（`online` 来自 hub） | — |
| 11 | GET | `/devices/:id` | 用户 | — | `DeviceDto` | 2001 |
| 12 | PATCH | `/devices/:id` | 用户 | `DeviceUpdateRequest{name?,trusted?}` | `DeviceDto` | 2001 |
| 13 | DELETE | `/devices/:id` | 用户 | — | 204 | 2001 |
| 14 | POST | `/pairings` | 用户 | `PairingStartRequest{device_id}` | 201 `PairingDto` | 2001 |
| 15 | POST | `/pairings/confirm` | 用户 | `PairingConfirmRequest{pairing_id,code}` | `PairingDto{confirmed:true}` | 2006/2007/2008/2009 |
| 16 | POST | `/sessions` | 设备 | `SessionCreateRequest` | 201 `SessionDto` | 2001/2002/2003/4006 |
| 17 | GET | `/sessions` | 用户 | — | `Vec<SessionDto>`（按设备过滤） | — |
| 18 | GET | `/sessions/:id` | 用户或设备（须为参与方） | — | `SessionDto` | 4001/4006 |
| 19 | POST | `/sessions/:id/approve` | 设备（必须是被控端） | `SessionApproveRequest{pin?}` | `SessionDto` | 4003/4006（**pin 不校验**） |
| 20 | POST | `/sessions/:id/deny` | 设备（必须是被控端） | `SessionDenyRequest{reason}` | `SessionDto` | 4003/4006、4008（reason 空/超 200 字） |
| 21 | POST | `/sessions/:id/end` | 设备（参与方） | `SessionEndRequest{reason?}` | `SessionDto` | 4006 |
| 22 | GET | `/sessions/:id/candidates` | 用户或设备（参与方） | — | `CandidateListDto` | 4001/4006 |
| 23 | POST | `/sessions/:id/candidates` | 设备（参与方） | `CandidateSubmitRequest{candidates}` | 202 `CandidateListDto` | 4008（空/超 32 条/字段空）、4002（会话已终态） |
| 24 | POST | `/sessions/:id/relay` | 用户或设备（参与方） | — | `RelayAllocation{endpoint,token,expires_at,max_kbps}` | 3004（中继关闭）、4006（未审批）、4001 |
| 25 | GET | `/ws` | 设备（升级期） | — | 101 Upgrade | 1008（无设备身份） |

补充规则（代码事实）：

- **`/healthz` 恒返回 200**，数据库不可用时 `status="degraded"`、`database="unavailable"`（`ER-9002` 只写日志）。负载均衡器若只看状态码，需要额外读取 body。
- **`/version` 的三个版本字段当前都等于 `APP_VERSION`**，`release_notes_url` 是占位 `https://example.invalid/...`。
- **`BAD_REQUEST` 复用 `SessionVersionMismatch(4008)`**：注册表没有专门的 400 码，`error.rs` 里有注释说明这个取舍。
- 路径参数解析失败一律映射为 404 语义（`DeviceNotFound`/`SessionNotFound`），避免泄露"ID 格式对不对"。

### 4.1 审计动作清单

`service::audit_action`：`auth.register`、`auth.login`、`auth.logout`、`auth.refresh`、`device.register`、`device.delete`、`pairing.start`、`pairing.confirm`、`session.create`、`session.approve`、`session.deny`、`session.end`、`relay.allocate`，以及 `ws.connect`。

审计写入是 **best-effort**：失败只记 `tracing::error`，不影响用户请求。

---

## 5. WebSocket 信令

### 5.1 握手时序

```
客户端                                         服务端
  │ GET /api/v1/ws  (Authorization: Bearer …)     │
  │──────────────────────────────────────────────►│ auth::authenticate → 必须带 device
  │◄───────────────────── 101 Switching ──────────│ ws.on_upgrade(serve)
  │                                               │
  │ Binary( Frame{kind=Signal, payload=Hello} )   │ 10s 超时（HELLO_TIMEOUT）
  │──────────────────────────────────────────────►│ 校验 device_id 一致、token 哈希、协议版本
  │◄──────────── Welcome{device_id,server_time_ms,│ 注册 hub（踢掉旧连接）
  │              heartbeat_ms,protocol_version}   │
  │◄──────────── Presence × N（同账号其他设备）    │ 快照
  │                                               │ broadcast 自己 online（except=self）
  │                                               │
  │ Ping{nonce,sent_at_ms} ──────────────────────►│
  │◄──────────── Pong{nonce,sent_at_ms,server_time_ms}
  │                                               │
  │ Candidates/Approve/Reject/End/Resync/Bye ────►│ 走 service::*
  │◄──────────── SessionState/IncomingSession/Candidates/Relay/Error/Kicked
```

### 5.2 消息表

| 方向 | 消息 | 字段 | 触发 |
|---|---|---|---|
| C→S | `Hello` | `device_id, device_token, protocol_version` | 首帧，必须 |
| C→S | `Ping` | `nonce, sent_at_ms` | 心跳 |
| C→S | `Candidates` | `session_id, generation, candidates[]` | 候选变化 |
| C→S | `Approve` | `session_id, pin?` | 被控端同意 |
| C→S | `Reject` | `session_id, reason` | 被控端拒绝 |
| C→S | `End` | `session_id, reason` | 任一端结束 |
| C→S | `Resync` | — | 请求 presence 快照 |
| C→S | `Bye` | — | 优雅关闭（服务端随后关闭 socket） |
| S→C | `Welcome` | `device_id, server_time_ms, heartbeat_ms, protocol_version` | 认证成功 |
| S→C | `Pong` | `nonce, sent_at_ms, server_time_ms` | 回应 Ping |
| S→C | `Presence` | `device_id, online, last_seen_ms` | 上下线、快照 |
| S→C | `IncomingSession` | `session` | 有人请求连接 |
| S→C | `SessionState` | `session_id, state, permissions` | 状态迁移 |
| S→C | `Candidates` | `session_id, generation, candidates` | 对端提交 |
| S→C | `Relay` | `session_id, relay{endpoint,token,expires_at,max_kbps}` | 分配完成 |
| S→C | `Error` | `code, message, fatal` | 业务拒绝（`fatal=false`）或协议错误（`fatal=true`） |
| S→C | `Kicked` | `reason` | 同设备新连接顶替旧连接 |

### 5.3 编码细节

- 正常路径：`Frame{kind=Signal(7)}` 二进制（8 字节头 + JSON），服务端同时**接受**文本 JSON（`Message::Text`）作为兼容路径（`decode_inbound`）。
- 心跳由客户端驱动，服务端不主动 ping；`heartbeat_ms` 只是建议值。
- 单设备只允许一条 socket：新连接 `register` 会给旧连接发 `Kicked{reason:"signed in from another connection"}`。
- `fatal=true` 之后服务端会 `close()`；`fatal=false` 只回一条 `Error`，连接继续可用。

---

## 6. SQLite 表结构

连接参数：`busy_timeout=5s`、`foreign_keys=ON`、`journal_mode=WAL`（内存库为 `memory`，忽略失败）。迁移用 `PRAGMA user_version`，当前 `SCHEMA_VERSION=1`，迁移在事务内完成。

```sql
-- 账号
CREATE TABLE users (
    id            TEXT PRIMARY KEY,          -- usr_…
    email         TEXT NOT NULL UNIQUE,      -- 已小写化
    display_name  TEXT NOT NULL,
    password_hash TEXT NOT NULL,             -- Argon2id PHC 串
    created_at    INTEGER NOT NULL           -- Unix ms
);

-- 设备
CREATE TABLE devices (
    id           TEXT PRIMARY KEY,           -- dev_…
    user_id      TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    platform     TEXT NOT NULL,              -- windows|macos|linux|android|ios|web
    app_version  TEXT NOT NULL,
    os_version   TEXT NOT NULL,
    public_key   TEXT NOT NULL,              -- base64 Ed25519
    fingerprint  TEXT NOT NULL,              -- sha256(pk)[..16] hex
    capabilities TEXT NOT NULL,              -- Capabilities JSON
    token_hash   TEXT NOT NULL UNIQUE,       -- SHA-256(device_token)
    trusted      INTEGER NOT NULL DEFAULT 0,
    revoked      INTEGER NOT NULL DEFAULT 0,
    last_seen    INTEGER NOT NULL,
    created_at   INTEGER NOT NULL
);
CREATE INDEX idx_devices_user ON devices(user_id);

-- 配对
CREATE TABLE pairings (
    id         TEXT PRIMARY KEY,             -- pair_…
    user_id    TEXT NOT NULL,
    device_id  TEXT NOT NULL,
    code_hash  TEXT NOT NULL,                -- HMAC(ticket_secret, pairing_id || code)
    attempts   INTEGER NOT NULL DEFAULT 0,
    confirmed  INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);
CREATE INDEX idx_pairings_device ON pairings(device_id);

-- 会话
CREATE TABLE sessions (
    id                   TEXT PRIMARY KEY,   -- ses_…
    host_device_id       TEXT NOT NULL,
    controller_device_id TEXT NOT NULL,
    controller_name      TEXT NOT NULL,      -- 审批弹窗展示用快照
    state                TEXT NOT NULL,      -- pending|approved|active|ended|rejected|expired
    mode                 TEXT NOT NULL,      -- control|view|files
    permissions          INTEGER NOT NULL,   -- SessionPermissions 位图（6 位）
    reason               TEXT,
    ticket               TEXT,               -- st1.*，终态时置 NULL
    relay_json           TEXT,               -- RelayAllocation JSON
    created_at           INTEGER NOT NULL,
    expires_at           INTEGER NOT NULL,
    approved_at          INTEGER,
    ended_at             INTEGER
);
CREATE INDEX idx_sessions_host ON sessions(host_device_id);
CREATE INDEX idx_sessions_controller ON sessions(controller_device_id);
CREATE INDEX idx_sessions_expires ON sessions(expires_at);

-- 候选（每次提交一行，JSON 数组）
CREATE TABLE candidates (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    device_id  TEXT NOT NULL,
    generation INTEGER NOT NULL,
    payload    TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE(session_id, device_id, generation)
);
CREATE INDEX idx_candidates_session ON candidates(session_id);

-- 刷新令牌（轮换 + 家族）
CREATE TABLE refresh_tokens (
    jti        TEXT PRIMARY KEY,
    user_id    TEXT NOT NULL,
    family_id  TEXT NOT NULL,
    token_hash TEXT NOT NULL,
    issued_at  INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    used_at    INTEGER,
    revoked    INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_refresh_user ON refresh_tokens(user_id);
CREATE INDEX idx_refresh_family ON refresh_tokens(family_id);

-- 审计
CREATE TABLE audit_log (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    at              INTEGER NOT NULL,
    action          TEXT NOT NULL,
    actor_user_id   TEXT,
    actor_device_id TEXT,
    target          TEXT,
    detail          TEXT,
    remote_addr     TEXT                      -- X-Forwarded-For/X-Real-IP 首段，截断 64 字符
);
CREATE INDEX idx_audit_at ON audit_log(at);
```

### 6.1 数据保留与增长

| 表 | 增长源 | 清理策略 | 现状 |
|---|---|---|---|
| `sessions` | 每次会话一行 | **无**（只置终态） | 需加按 `ended_at`/`expires_at` 的归档或删除 |
| `candidates` | 每次候选提交一行 | **无** | 需随会话终态删除 |
| `audit_log` | 每次敏感操作一行 | **无** | 需按天分区/归档 |
| `refresh_tokens` | 每次登录/刷新 | 维护任务 `prune_refresh_tokens` | 已实现 |
| `pairings` | 每次配对 | 维护任务 `prune_pairings` | 已实现 |

> 这是"能跑"和"能长期跑"的差别：三张表没有清理，生产环境需要补迁移或外部归档。

---

## 7. 会话状态机

### 7.1 状态与迁移

| 当前 | 事件 | 下一状态 | 副作用 | 代码 |
|---|---|---|---|---|
| — | `POST /sessions`（`require_approval=true`） | `pending` | 写库、审计、`IncomingSession` 给被控端 | `create_session` |
| — | `POST /sessions`（`require_approval=false`） | `approved` | 直接签票据、`approved_at=now`、广播 `SessionState` | 同上 |
| `pending` | `approve` | `approved` | 签票据、`approved_at`、广播 | `approve_session` |
| `pending` | `deny` | `rejected` | `ticket=NULL`、`ended_at`、释放中继、广播 | `deny_session` |
| `pending/approved/active` | `end`（任一端） | `ended` | `ticket=NULL`、`ended_at`、释放中继、广播 | `end_session` |
| 非终态 | `expires_at <= now` | `expired` | 广播、释放中继 | `expire_if_due` / `expire_sessions` |
| `approved`/`active` | `POST /relay` | 不变 | 分配 tag、写 `relay_json`、给双方 `Relay` | `allocate_relay` |
| 任意非终态 | `POST /candidates` | 不变 | 存候选（generation 单调）并转发 | `submit_candidates` |

### 7.2 不变式

1. **只能被控端审批/拒绝**：`record.host_device_id != host.id` → `ER-4006`。
2. **只能从 `pending` 审批/拒绝**：否则 `ER-4003`。
3. **终态不可逆**：`end` 对终态会话幂等返回；`approve/deny` 在终态下返回 `ER-4003`。
4. **参与者限定**：候选/结束要求调用设备是 host 或 controller；查询允许"同账号用户令牌"或"参与设备"。
5. **票据只在 `approved` 之后存在**：`pending` 阶段 `SessionDto.ticket` 为 `None`。
6. **中继只在 `approved`/`active` 可分配**，其余状态 `ER-4006`。

### 7.3 `active` 状态的问题（必须知道）

`SessionState::Active` 在类型、数据库字符串、`allocate_relay` 的匹配分支里都存在，但**没有任何代码路径写入它**：

- 对等层握手成功后没有回调控制面；
- 服务端也没有"探测 UDP 是否连通"的能力。

结果：控制面看到的会话永远停在 `approved`，直到 `end`/`expire`。这影响：

- 诊断页无法显示"正在串流"；
- 无法基于 `active` 做计费/并发限制；
- `relay` 分配仍可用（因为允许 `approved`）。

修复建议（未实现）：新增 `POST /sessions/:id/active`（或 WS `SessionActive`），要求双方在握手完成后各上报一次，服务端在两侧都上报后置 `active`。

### 7.4 并发冲突

- 审批与结束并发：两个请求都读同一行 → 都可能通过 `parse_state` 检查 → 后写者覆盖。当前**没有**用事务或 `UPDATE … WHERE state=?` 做 CAS。
- 两个审批请求并发：会产生两个不同票据（第二个覆盖第一个），先拿到旧票据的一端会握手失败（prologue 不同）。
- 影响有限（同一被控端同一时刻只有一个用户操作），但在自动化/重试场景下需要加乐观锁。

---

## 8. 中继（UDP 数据面）

### 8.1 数据报格式

```
 0        4        5                                    n
 +--------+--------+------------------------------------+
 | tag u32| slot u8| payload（客户端已是 AEAD 密文）      |
 +--------+--------+------------------------------------+
```

| 字段 | 长度 | 说明 |
|---|---|---|
| `tag` | 4（大端 u32） | 随机分配的非零 u32，唯一标识一次分配 |
| `slot` | 1 | `0`=被控端（`SLOT_HOST`）、`1`=主控端（`SLOT_CONTROLLER`），其他值丢弃 |
| `payload` | 余下 | 原样转发，中继不解析 |

头部常量在两边一致：`er-server/src/relay.rs` 与 `er-net/src/relay.rs` 的 `RELAY_HEADER_LEN = 5`。

### 8.2 分配与转发

```
allocate(session_id, now):
  清理：retain(未过期 && 不同 session)
  随机 tag（≠0、不冲突）→ sign_relay_token(secret, tag, session, expires_at)
  插入 Allocation{session_id, slots:[None,None], expires_at}
  返回 RelayAllocation{endpoint, token, expires_at, max_kbps}

handle_datagram(datagram, source):
  parse(tag, slot, payload)            → 失败 dropped_malformed
  查 tag                               → 无 dropped_unknown_tag / 过期 dropped_expired
  slot 归一化（0/1）                    → 其他 dropped_malformed
  slots[slot] == None → 绑定 source，转发给另一槽（若已绑定）
  slots[slot] != source → dropped_spoofed
  目标槽未绑定 → dropped_unpaired
  否则 socket.send_to(datagram, 目标地址)   // 整包原样转发，含 5 字节头
```

### 8.3 安全属性与限制

| 属性 | 说明 |
|---|---|
| 零知识 | 只读 5 字节头；载荷是端到端 AEAD 密文 |
| 槽位锁定 | 首次从某地址发来的 slot 被绑定，之后地址不同即丢弃（限制旁路注入到绑定前窗口） |
| 不可伪造 | 伪造者需要知道 `tag`（32 位随机）且抢在真实端点前绑定 |
| **不校验 token** | `verify_relay_token` 只在测试与 `ticket.rs` 单测里被调用；`handle_datagram` 不验签。token 目前是"给客户端看的凭证"，不是中继准入条件 |
| **不限速** | `relay_max_kbps` 只写进 `RelayAllocation`，转发路径没有令牌桶 |
| 过期 | 分配 TTL 默认 1800s，`spawn_cleanup` 每 30s 清理 |
| 单点 | 分配表在内存，进程重启后全部失效（客户端需重新 `POST /relay`） |

### 8.4 统计计数器（`RelayStatsSnapshot`）

`forwarded`、`bytes_forwarded`、`dropped_unknown_tag`、`dropped_expired`、`dropped_unpaired`、`dropped_spoofed`、`dropped_malformed`、`send_errors`。

这些值**目前没有 HTTP 出口**（`stats()` 只在测试里用）。上线前需要接到 `/metrics` 或管理接口。

---

## 9. 容量与带宽估算

> **以下全部是公式与假设，不是实测值。** 任何对外承诺必须先按第 9.5 节的方法测一遍。

### 9.1 假设

| 参数 | 取值 | 来源 |
|---|---|---|
| 心跳间隔 | 15s（`heartbeat_ms`） | `ServerConfig` 默认 |
| 每设备 WS 连接数 | 1（新连接顶替旧连接） | `hub.register` |
| 单条 DB 查询延迟 | 0.2–1 ms（WAL + 索引，单连接串行） | **待实测** |
| 会话平均时长 | 30 min | 产品假设 |
| 视频码率 | 8–12 Mbps（1080p60 H.264） | `VideoProfile::default` = 12000 kbps |
| 音频码率 | 128 kbps | `AudioConfig` 默认 |
| 中继利用率 | 20% 会话走中继 | **待实测**（取决于 NAT 类型分布） |

### 9.2 控制面 QPS

```
WS 心跳 QPS        = 在线设备数 / heartbeat_s
会话操作 QPS       = 峰值会话建立速率 × 每会话请求数（≈8：create/approve/candidates×2/relay/end…）
总 DB 操作 QPS     ≈ WS 心跳 QPS × 0.3（Ping 不落库，只有上线/断线写 last_seen）
                     + 会话操作 QPS × 3（create/approve/end 各写一次）
                     + 审计 QPS（每次敏感操作一行）
```

示例：10,000 在线设备、15s 心跳、峰值 50 会话/秒：

```
心跳 QPS      = 10000 / 15 ≈ 667
会话 DB QPS   = 50 × 3 = 150
审计 QPS      = 50 × 4 = 200
总 DB QPS     ≈ 1000（保守按 1.0 计算）
DB 占用       ≈ 1000 × 0.5ms = 0.5 core（单连接串行，理论可撑）
```

**瓶颈不在 CPU，而在"单连接串行"**：一旦某条查询慢到 5ms（例如 `list_sessions_for_user` 全表扫），整体 QPS 上限就是 200。这就是第 10 节要先做读写分离的原因。

### 9.3 内存

| 项 | 单设备/单会话开销 | 说明 |
|---|---|---|
| hub 条目 | ≈ 100 B + channel 队列 | `HashMap<DeviceId, ClientEntry>` + unbounded channel |
| 排队信号 | 每条 `SessionState`/`Presence` ≈ 100–300 B | 慢客户端会累积（**无上限**） |
| 中继分配 | ≈ 80 B（`Allocation`） | 每会话一条 |
| WS 连接 | axum/tungstenite 缓冲区（KB 级） | 取决于实现 |

估算：10,000 在线设备 ≈ 数 MB 级；**风险在慢客户端导致的 unbounded 队列**（见 [overview](overview.md) 第 9 节 R7）。

### 9.4 中继带宽（成本主项）

```
单会话中继带宽（双向） = (视频 kbps + 音频 kbps) × 1000 / 8 × 2  字节/秒
月度流量              = 单会话带宽 × 会话时长 × 会话数 × 30 天
```

示例（12 Mbps 视频 + 128 kbps 音频）：

| 场景 | 单会话双向 | 每天 2 小时 × 100 会话 | 月流量 |
|---|---|---|---|
| 1080p60 12 Mbps | ≈ 3.03 MB/s | ≈ 2.18 TB/天 | ≈ **65 TB/月** |
| 1080p30 6 Mbps | ≈ 1.53 MB/s | ≈ 1.10 TB/天 | ≈ 33 TB/月 |
| 720p30 3 Mbps | ≈ 0.78 MB/s | ≈ 0.56 TB/天 | ≈ 17 TB/月 |

自建中继的成本估算与选型见 [deployment](../operations/deployment.md) 第 9 节。要点：**中继是纯成本项，产品必须尽量让流量走 P2P**（这也是 [network-architecture](network-architecture.md) 把"打洞成功率"列为核心指标的原因）。

### 9.5 怎么测（待实测项的方法）

| 指标 | 方法 | 通过标准（建议） |
|---|---|---|
| 单 DB 查询延迟 | 在 `db::call` 外包一层计时，压测 `/sessions` 列表接口 | p99 < 5 ms |
| 控制面 QPS | `wrk`/`oha` 打 `/healthz`（无 DB）与 `/me`（有 DB）对比 | 有 DB 时 ≥ 500 QPS |
| WS 并发连接 | 单机起 N 个 tokio 客户端逐步加压 | 10k 连接不 OOM |
| 中继吞吐 | 两个客户端经中继打流，用 `RelayStatsSnapshot.bytes_forwarded` 核对 | 达到网卡线速的 60% 以上 |
| 内存增长 | 1 小时压测观察 RSS 曲线 | 无单调增长（排除日志） |

---

## 10. 单机到多实例的演进路径

### 10.1 阶段 0（现状）：单进程

```
[axum HTTP/WS] ──┬── SQLite（单文件）
                 ├── Hub（进程内 HashMap）
                 └── Relay（进程内 UDP + 分配表）
```

适用：单区域、≤ 数万设备、可接受重启即断线。

### 10.2 阶段 1：读写分离 + 统计外置

| 改动 | 原因 | 阻塞点 |
|---|---|---|
| 审计/统计写异步队列（或独立 SQLite 文件） | 审计是纯追加，不该和会话抢锁 | 无 |
| 给 `sessions`/`candidates` 加清理任务 | 表会无限增长 | 需要产品定义保留期 |
| 增加 `/metrics` | 可观测性 | 无 |

### 10.3 阶段 2：中继独立部署

```
        ┌──────────────┐        ┌──────────────┐
        │ 控制面 × N   │        │ 中继 × M     │
        │ (无状态化)    │──分配──►│ (就近部署)    │
        └──────┬───────┘        └──────────────┘
               │
        ┌──────▼───────┐
        │ PostgreSQL   │
        └──────────────┘
```

前提：把"分配表"从进程内存搬到共享存储（或让控制面把分配下发给中继的 admin API）。当前 `RelayService::allocate` 直接操作本地 HashMap，**必须先抽 trait**。

### 10.4 阶段 3：信令层水平扩展

| 阻塞点 | 现状 | 解决 |
|---|---|---|
| presence 在进程内 | `Hub` 是 `Arc<Mutex<HashMap>>` | Redis pub/sub 或 NATS 广播，本地只保留连接 |
| `SessionState` 扇出 | `hub.send` 只发本进程 | 发布到消息总线，各节点按 device 订阅 |
| 会话"active"判定 | 无 | 需要共享状态 |
| 令牌密钥 | `jwt_secret` 单值 | 多实例共享同一密钥（或 JWKS + 轮换） |
| SQLite | 单写者 | PostgreSQL；或每租户一库 |

### 10.5 不该做的事

- ❌ 一开始就拆微服务：会话/设备/审计强相关，拆开就是分布式事务。
- ❌ 用 SQLite 做多实例共享（NFS 上的 SQLite 会损坏）。
- ❌ 让中继回源控制面查 tag（每次转发一次 RPC → 延迟与成本双爆）。正确做法是"分配时把 tag 推给中继"。

---

## 11. 现状与缺口

| 能力 | 状态 | 备注 |
|---|---|---|
| REST 全部 24 个端点 + WS | 已实现 | 见第 4 节；有 `tests/control_plane.rs`、`tests/ws_signal.rs` 覆盖 |
| SQLite 迁移与查询 | 已实现 | 单连接串行；无清理任务（除 refresh/pairing） |
| 会话状态机 | 已实现（缺 `active`） | 见 7.3 |
| 中继转发 | 已实现 | 有 `tests/relay_udp.rs`；无 token 校验、无限速、无指标出口 |
| 多实例 | 未实现 | 见第 10 节 |
| 管理后台 | 未实现 | 无接口 |
| 邮件/短信验证 | 未实现 | 注册即生效 |
| 限流 | 未实现 | 只有 `AuthRateLimited` 错误码，没有任何限流中间件 |
| 优雅停机 | 已实现 | `with_graceful_shutdown`（ctrl_c / SIGTERM） |
| 备份/恢复 | 未实现 | SQLite 文件级备份可手工做，见 [deployment](../operations/deployment.md) |

---

## 附：错误码到 HTTP 状态的映射（服务端视角）

`ErrorCode::http_status()` 是唯一来源。要点：

| 状态 | 触发码（举例） |
|---|---|
| 400 | `SessionVersionMismatch`(4008，含所有请求体错误)、`NetMtuExceeded`、`ClipboardUnsupportedFormat` |
| 401 | `AuthInvalidCredentials`、`AuthTokenExpired`、`AuthTokenInvalid`、`AuthRefreshReuse` |
| 403 | `AuthForbidden`、`SessionPermissionDenied`、`FileAccessDenied`、`ClipboardPermissionDenied` |
| 404 | `DeviceNotFound`、`SessionNotFound`、`FileNotFound` |
| 409 | `DeviceOffline`、`SessionAlreadyActive`、`AuthEmailTaken`、`DeviceAlreadyBound`、`FileAlreadyExists` |
| 413 | `FileTooLarge`、`ClipboardPayloadTooLarge` |
| 429 | `AuthRateLimited`、`PairingTooManyAttempts`、`InputRateLimited` |
| 500 | 所有 `number() >= 9000` 的码（`InternalError`、`InternalStorage`…） |
| 501 | `NotImplemented` |
