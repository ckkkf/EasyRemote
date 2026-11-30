# 服务端架构（er-server）

> 上游文档：[总体架构](overview.md)（第 3 节控制面/数据面边界、第 4 节连接时序）、[安全模型](security.md)（信任边界与连接授权）。
> 本文覆盖 crates/er-server 的模块划分、REST 路由表、WS 信令、表结构与数据访问、会话状态机、中继数据报格式、容量估算与多实例架构。
>
> 核实基准：2026-11-28 工作树（"唯一可以真正运行"这句话已过期：`er-hostd`/`er-control` 也能跑）。
>
> **⚠️ 2026-11-29 拍板变更**：服务端从"可自建组件"改为**单一官方云**；新增图形验证码账号、
> 设备码、连接策略、`/client/bootstrap` 下发、配对 PIN 中介、`/admin/*` 运营域；
> 中继职责移交 EasyTier relay/rendezvous 节点（本 crate 的 UDP 中继降级为 legacy）。
> 新的职责清单见 [requirements.md](../product/requirements.md) 第 3 节与
> [ADR-0008](decisions/0008-single-cloud-saas.md)。本文第 4 节路由表是**现状**，不是目标。

## 目录

- [1. 模块划分](#1-模块划分)
- [2. 启动与依赖装配](#2-启动与依赖装配)
- [3. 配置项（ServerConfig 全字段）](#3-配置项serverconfig-全字段)
- [4. REST 路由表](#4-rest-路由表)
- [5. WebSocket 信令](#5-websocket-信令)
- [6. 表结构与数据访问](#6-表结构与数据访问)
- [7. 会话状态机](#7-会话状态机)
- [8. 中继（legacy，已由 EasyTier 接管）](#8-中继legacy已由-easytier-接管)
- [9. 容量与成本估算](#9-容量与成本估算)
- [10. 多实例架构（目标形态）](#10-多实例架构目标形态)
- [11. 现状与缺口](#11-现状与缺口)

---

## 1. 模块划分

| 模块 | 文件 | 职责 | 依赖 |
|---|---|---|---|
| `config` | `src/config.rs` | JSON 配置 + `ER_SERVER_*` 环境变量覆盖 + 交叉校验 | er-core |
| `db` | `src/db/` | Postgres 连接池（sqlx）+ 按表拆分的查询函数；迁移在仓库根 `migrations/`（[ADR-0011](decisions/0011-data-layer-multi-instance.md)） | sqlx |
| `auth` | `src/auth.rs` | Argon2id 口令、HS256 访问令牌、设备令牌（哈希存储）、refresh 轮换与家族撤销、`AuthContext` | argon2、hmac、sha2 |
| `ticket` | `src/ticket.rs` | **legacy**：会话票据 `st1.*`、中继令牌 `rly1.*`（HMAC-SHA256，常数时间比较）。新模型改为"一次性建连参数"（§12.2），此模块随 legacy 会话下线 | hmac、subtle |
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
| Postgres 连接池（sqlx） | `PgPool`（默认 10 连接，见 ADR-0011） | 并发不再全库串行；容量上限变成连接数与慢查询 |
| Redis | 连接管理器（5s 超时 + 2 次重试 + 10s 总超时） | presence/限流/验证码/锁/扇出都在这里；Redis 不可用时启动即失败 |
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
| `database_url` | string | 空（**必须配置**） | 必须能连上 | `ER_SERVER_DATABASE_URL` | Postgres 连接串（§6.1） |
| `redis_url` | string | `redis://127.0.0.1:6379` | 以 `redis://`/`rediss://` 开头 | `ER_SERVER_REDIS_URL` | Redis 连接串 |
| `jwt_secret` | string | 空（**必须配置**） | ≥16 字节 | `ER_SERVER_JWT_SECRET` | 访问令牌 HMAC 密钥 |
| `ticket_secret` | string | 空（**必须配置**） | ≥16 字节，且 ≠ `jwt_secret` | `ER_SERVER_TICKET_SECRET` | legacy 票据/中继令牌 + 配对码盐（新模型下仅用于配对 PIN 的 HMAC 盐） |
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

所有路径以 `/api/v1` 开头；错误体统一为 `ErrorBody{code,er_code,message,detail?,request_id?}`。

- `code` 是 `ErrorCode` 序列化后的 SCREAMING_SNAKE_CASE 名（如 `AUTH_INVALID_CREDENTIALS`），**程序分支**用它；
- `er_code` 是同一码的 ER 编号（如 `ER-1001`），**客户端文案映射**用它——这样每个客户端不用各自维护一份「名字 → 编号」的表；
- 两个字段都不会含内部信息（安全用例 `secrets_never_reach_logs_or_bodies` 会扫一遍字段名与内容）。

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
| 10 | GET | `/devices` | 用户 | `limit`（≤100，默认 20）、`cursor` | `Page<DeviceDto>`（`online` 来自 Redis presence） | 400（limit/cursor 不合法） |
| 11 | GET | `/devices/:id` | 用户 | — | `DeviceDto` | 2001 |
| 12 | PATCH | `/devices/:id` | 用户 | `DeviceUpdateRequest{name?,trusted?}` | `DeviceDto` | 2001 |
| 13 | DELETE | `/devices/:id` | 用户 | — | 204 | 2001 |
| 14 | POST | `/pairings` | 用户 | `PairingStartRequest{device_id}` | 201 `PairingDto` | 2001 |
| 15 | POST | `/pairings/confirm` | 用户 | `PairingConfirmRequest{pairing_id,code}` | `PairingDto{confirmed:true}` | 2006/2007/2008/2009 |
| 16 | POST | `/sessions` | 设备 | `SessionCreateRequest` | 201 `SessionDto` | 2001/2002/2003/4006 |
| 17 | GET | `/sessions` | 用户 | `limit`、`cursor` | `Page<SessionDto>`（设备令牌只看到自己参与的会话，过滤写进 SQL） | 400（limit/cursor 不合法） |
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

### 4.1 补全的端点（2026-11-30 核对）

上面那张表只覆盖**核心流程**，随着 P5–P10 加了一堆端点没同步进来。
下面这些是核对后补上的，`scripts/check-routes-doc.sh` 会保证「代码有的，这里必须有」。

| 方法 | 路径 | 认证 | 用途 |
|---|---|---|---|
| GET | `/metrics` | 无（内网） | Prometheus 指标（部署侧抓取；不在 `/api/v1` 下） |
| GET | `/bootstrap` | 无 | 服务端接入点与 TLS pins（客户端首启取用） |
| GET | `/update` | 无 | 更新清单：按 `x-er-platform` 与灰度比例返回 |
| GET | `/audit` | 用户 | 本人审计流水（游标分页） |
| PUT | `/me/password` | 用户 | 改密：验旧口令 → 写新哈希 → **撤销该账号全部 refresh token** |
| GET | `/pairings` | 用户 | 列出本账号的配对记录（游标倒序分页，**不含配对码**） |
| GET | `/pairings/:id` | 用户 | 查一条配对记录（归属写进 SQL，越权与不存在同响应） |
| POST | `/client/posture` | 用户 | 客户端上报安全姿态（是否带调试器/未 strip），只上报不阻断 |
| POST | `/networks/rotate` | 用户 | 轮换账号虚拟网密钥：版本 +1 并踢掉在线设备 |
| POST | `/devices/:id/revoke` | 用户 | 撤销自己的设备（令牌立即失效） |
| POST | `/sessions/:id/active` | 设备 | 标记会话已建立（进入 active） |
| GET | `/sessions/:id/connect` | 设备（参与方） | 一次性建连参数，取一次即焚 |
| POST | `/sessions/:id/data-token` | 设备（参与方） | 签发数据通道令牌（`dt1.`，短 TTL） |
| GET | `/sessions/:id/data-secret` | 设备（参与方） | 取数据通道对称密钥（AEAD 用） |
| POST | `/sessions/:id/path` | 设备（参与方） | 上报实际选路（direct / relay），进审计 |
| GET | `/sessions/:id/media` | 设备（参与方） | 浏览器主控端的 WebSocket 媒体桥 |
| GET | `/sessions/:id/media/stats` | 设备（参与方） | 媒体桥统计（帧数/丢帧/延迟） |
| GET | `/internal/network/pending-removals` | 内部令牌 | 待移出虚拟网的设备（供入网节点轮询） |
| POST | `/internal/network/pending-removals/ack` | 内部令牌 | 确认已移出 |

**运营域**（`ad1.` 令牌，与用户/设备令牌**完全隔离**）：

| 方法 | 路径 | 用途 |
|---|---|---|
| POST | `/admin/session` | 运营登录：用 bootstrap token 换 `ad1.` 令牌（与用户/设备令牌完全隔离） |
| GET | `/admin/users/:id` | 查用户（状态/邮箱/创建时间） |
| POST | `/admin/users/:id/:action` | 封禁 / 解封（`ban` / `unban`） |
| GET | `/admin/sessions` | 会话全量查询（游标分页） |
| POST | `/admin/version` | 发布版本策略（下限/最新/灰度百分比） |
| GET | `/admin/audit` | 审计全量查询（游标分页，可按 action 过滤） |
| POST | `/admin/devices/:id/revoke` | 强制撤销设备（运营止血用） |
| POST | `/admin/releases` | 发布更新产物（版本 + 下载地址 + sha256 + 签名） |
| POST | `/admin/switches` | 运行期开关（如一键关无人值守） |

### 4.2 审计动作清单

`service::audit_action`（**这张表要与 `crates/er-server/src/service.rs` 的常量逐条对齐**，共 32 条）：

- **账号**：`auth.register`、`auth.login`、`auth.logout`、`auth.refresh`、`auth.password_change`
- **设备**：`device.register`、`device.delete`、`device.revoke`、`device.policy`、`device.pin.upload`、`device.pin.use`
- **配对/会话**：`pairing.start`、`pairing.confirm`、`session.create`、`session.approve`、`session.deny`、`session.verify`、`session.reject`、`session.active`、`session.end`、`relay.allocate`、`data.token`
- **网络与客户端**：`network.rotate`、`client.posture`、`ws.connect`
- **运营域**：`admin.login`、`admin.ban`、`admin.unban`、`admin.device.revoke`、`admin.switch`、`admin.version.publish`、`admin.release.publish`

审计写入是 **best-effort**：失败只记 `tracing::error`，不影响用户请求。

---

### 4.3 错误响应体与 `detail` 契约

所有失败响应的形状固定（R5）：

```json
{"code": 2001, "er_code": "DEVICE_NOT_FOUND", "message": "设备不存在或已解绑", "detail": null, "request_id": null}
```

`detail` **不是自由文本**：它只允许下列前缀，其余一律丢弃并记一条 debug 日志
（`er-server/src/error.rs` 的 `SAFE_DETAIL_PREFIXES`）。这条闸存在的意义是：
数据库错误、serde 报错、文件路径只能进日志，不能顺着 `detail` 漏给前端。

| 前缀 | 什么时候出现 | 客户端该怎么用 |
|---|---|---|
| `retry_after=<秒>` | **所有可重试的码**（限流、网络选路、编解码、存储瞬时故障……） | 把「稍后再试」换成具体秒数；限流那条文案直接写进句子 |
| `attempts=<n>` | 验证码/连接码试错 | 显示「还剩几次」 |
| `field=<名>` | 请求体校验失败 | 高亮那个输入框 |
| `mode=<模式>` | 会话模式相关错误 | 提示当前模式 |
| `session=<id>` | 会话相关错误 | 便于对日志 |

**`retry_after` 的覆盖面在 2026-11-30 扩过**：以前只有限流那条由 `ratelimit.rs` 手写，
其余 13 个可重试码不带等待建议（`ErrorCode::retry_after()` 写好了却没人调）。
现在 `ApiError::body()` 会兜底填；调用方自己给的 `detail` 优先，不被覆盖。

两个客户端都读它：Dart 在 `apps/client/lib/api/errors.dart` 的 `retryAfter`，
Web 在 `apps/web/src/api/errors.ts` 的 `retryAfterSeconds`。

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

## 6. 表结构与数据访问

### 6.1 连接与迁移

| 项 | 目标 | 现状（2026-11-29） |
|---|---|---|
| 驱动 | `sqlx`（Postgres，连接池） | ✅ 已达成：`Db` 就是 `PgPool` |
| 迁移 | `migrations/` 目录，up/down 成对 | ✅ 0001–0011，每测试独立 schema |
| 查询 | 手写 SQL + `query_as`（不引 ORM） | ✅ `sqlx::query_as::<_, Record>` |
| 并发 | 连接池 + MVCC | ✅ 池化；慢查询看 `EXPLAIN`（R10） |

> 历史上那套 SQLite DDL 已删除（G28 关闭）。**不并行维护两套**。

### 6.2 表结构（Postgres）

```sql
-- 账号：用户名与邮箱都可登录
CREATE TABLE users (
    id            TEXT PRIMARY KEY,              -- usr_…
    username      TEXT NOT NULL UNIQUE,          -- 登录标识，小写
    email         TEXT UNIQUE,                   -- 可空，可后绑
    display_name  TEXT NOT NULL,
    password_hash TEXT NOT NULL,                 -- Argon2id PHC 串
    status        TEXT NOT NULL DEFAULT 'active',-- active | banned
    created_at    BIGINT NOT NULL                -- Unix ms
);

-- 设备
CREATE TABLE devices (
    id            TEXT PRIMARY KEY,              -- dev_…
    user_id       TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name          TEXT NOT NULL,
    platform      TEXT NOT NULL,                 -- windows | macos | android
    app_version   TEXT NOT NULL,
    os_version    TEXT NOT NULL,
    public_key    TEXT NOT NULL,                 -- base64url Ed25519
    fingerprint   TEXT NOT NULL,                 -- sha256(pk) 前 16 hex
    capabilities  JSONB NOT NULL DEFAULT '{}',   -- 能力位
    token_hash    TEXT NOT NULL UNIQUE,
    device_code   TEXT NOT NULL,                 -- 9 位数字，账号内唯一
    virtual_ip    TEXT,                          -- 账号网段内固定分配（10.144.<seg>.<host>）
    policy        TEXT NOT NULL DEFAULT 'approval', -- approval | password | unattended
    connect_password_hash TEXT,                  -- 连接验证码的 Argon2id
    unattended_confirmed_at BIGINT,              -- 无人值守二次确认时间；为空则策略不生效
    can_host      BOOLEAN NOT NULL DEFAULT TRUE,
    trusted       BOOLEAN NOT NULL DEFAULT FALSE,
    revoked       BOOLEAN NOT NULL DEFAULT FALSE,
    last_seen     BIGINT NOT NULL,
    created_at    BIGINT NOT NULL
);
-- 设备码只在账号内唯一：跨账号重复是允许的，避免把 1e9 的空间摊薄成全局枚举靶场。
CREATE UNIQUE INDEX idx_devices_user_code ON devices (user_id, device_code);
CREATE UNIQUE INDEX idx_devices_user_vip ON devices (user_id, virtual_ip) WHERE virtual_ip IS NOT NULL;
CREATE INDEX idx_devices_user ON devices (user_id);
CREATE INDEX idx_devices_presence ON devices (user_id, last_seen DESC);

-- 图形验证码（也可放 Redis，二选一，不要两边都写）
CREATE TABLE captchas (
    id         TEXT PRIMARY KEY,
    answer_hash TEXT NOT NULL,
    purpose    TEXT NOT NULL,                    -- login | register
    attempts   SMALLINT NOT NULL DEFAULT 0,
    created_at BIGINT NOT NULL,
    expires_at BIGINT NOT NULL
);

-- 会话
CREATE TABLE sessions (
    id                   TEXT PRIMARY KEY,       -- ses_…
    host_device_id       TEXT NOT NULL,
    controller_device_id TEXT NOT NULL,
    controller_name      TEXT NOT NULL,          -- 弹窗展示快照
    state                TEXT NOT NULL,          -- pending|approved|active|ended|rejected|expired
    mode                 TEXT NOT NULL,          -- control | view | files
    policy               TEXT NOT NULL,          -- 本次会话走的放行方式
    permissions          INTEGER NOT NULL,       -- 六位权限位图
    reason               TEXT,
    connect_params       JSONB,                  -- 一次性建连参数（虚拟 IP/端口/PIN 引用）
    created_at           BIGINT NOT NULL,
    expires_at           BIGINT NOT NULL,
    approved_at          BIGINT,
    ended_at             BIGINT
);
CREATE INDEX idx_sessions_host ON sessions (host_device_id, created_at DESC);
CREATE INDEX idx_sessions_controller ON sessions (controller_device_id, created_at DESC);
CREATE INDEX idx_sessions_expires ON sessions (expires_at) WHERE ended_at IS NULL;

-- 配对 PIN 中转（一次性）
CREATE TABLE device_pins (
    device_id  TEXT PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    pin_hash   TEXT NOT NULL,
    session_id TEXT,
    created_at BIGINT NOT NULL,
    expires_at BIGINT NOT NULL
);

-- 刷新令牌（轮换 + 家族）
CREATE TABLE refresh_tokens (
    jti        TEXT PRIMARY KEY,
    user_id    TEXT NOT NULL,
    family_id  TEXT NOT NULL,
    token_hash TEXT NOT NULL,
    issued_at  BIGINT NOT NULL,
    expires_at BIGINT NOT NULL,
    used_at    BIGINT,
    revoked    BOOLEAN NOT NULL DEFAULT FALSE
);
CREATE INDEX idx_refresh_user ON refresh_tokens (user_id);
CREATE INDEX idx_refresh_family ON refresh_tokens (family_id);

-- 审计（只追加）
CREATE TABLE audit_log (
    id              BIGSERIAL PRIMARY KEY,
    at              BIGINT NOT NULL,
    action          TEXT NOT NULL,
    actor_user_id   TEXT,
    actor_device_id TEXT,
    target          TEXT,
    detail          JSONB,
    remote_addr     TEXT                         -- X-Forwarded-For 首段，截断 64
);
CREATE INDEX idx_audit_at ON audit_log (at DESC);
CREATE INDEX idx_audit_user_time ON audit_log (actor_user_id, at DESC);
```

> `pairings`（6 位配对码）与 `candidates`（自研打洞候选）属于 legacy 模型，目标态不再使用；
> 迁移时保留表结构直到 legacy 会话下线，之后删除。

### 6.3 数据保留与增长

| 表 | 增长源 | 策略 | 现状 |
|---|---|---|---|
| `sessions` | 每次会话一行 | 按 `ended_at` 归档，热表只留 90 天 | 未实现 |
| `audit_log` | 每次敏感操作一行 | 按月分区 / 归档，保留 ≥180 天 | 未实现 |
| `refresh_tokens` | 每次登录/刷新 | 维护任务清理 | 已实现（legacy 版） |
| `captchas` / `device_pins` | 每次登录/配对 | TTL 清理任务 | 未实现 |
| `candidates` | legacy 候选提交 | 随 legacy 下线删除 | 无清理 |

**分页**：所有列表查询按游标分页（`(created_at, id)`），默认 20、上限 100，见 AGENTS.md R8.2。

---

## 7. 会话状态机

> 状态机本身仍然有效（pending → approved → active → ended/rejected/expired）。
> 注意：下文出现的"签票据"是**现状实现**（legacy Noise 会话用 `st1.*` 做 prologue）；
> 新模型在 approved 后下发的是**一次性建连参数**（虚拟 IP / 端口 / 配对 PIN），不是票据。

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
- 无法基于 `active` 做并发限制与在线统计；
- `relay` 分配仍可用（因为允许 `approved`）。

修复建议（未实现）：新增 `POST /sessions/:id/active`（或 WS `SessionActive`），要求双方在握手完成后各上报一次，服务端在两侧都上报后置 `active`。

### 7.4 并发冲突

- 审批与结束并发：两个请求都读同一行 → 都可能通过 `parse_state` 检查 → 后写者覆盖。当前**没有**用事务或 `UPDATE … WHERE state=?` 做 CAS。
- 两个审批请求并发：会产生两个不同票据（第二个覆盖第一个），先拿到旧票据的一端会握手失败（prologue 不同）。
- 影响有限（同一被控端同一时刻只有一个用户操作），但在自动化/重试场景下需要加乐观锁。

---

## 8. 中继（legacy，已由 EasyTier 接管）

2026-11-29 之前中继是本仓库自研的 UDP 转发：5 字节头（`tag u32` + `slot u8`）+ 原样转发密文，
配 `rly1.*` 令牌与进程内分配表。

**现在中继由 EasyTier 承担**：NAT 打不通时，EasyTier 的 relay 节点转发加密隧道流量，
我方服务器只负责部署与就近调度（G16），不再自己实现转发协议。

保留代码：`er-server/src/relay.rs`（分配表 + 槽位 + 统计）与 `er-net/src/relay.rs`（客户端封装），
仅供 legacy 自研会话与 `er-cli doctor` 的 UDP 探针使用，**不再扩展**。

---

## 9. 容量与成本估算

> 全部是公式与假设，不是实测值。任何对外承诺必须先按第 9.4 节的方法测一遍。

### 9.1 假设

| 参数 | 取值 | 来源 |
|---|---|---|
| 心跳间隔 | 15s | `ServerConfig.heartbeat_ms` |
| 每设备 WS 连接数 | 1（新连接顶替旧连接） | `hub` + Redis 锁 |
| 单条 DB 查询延迟 | 0.3–2 ms（Postgres，连接池） | **待实测** |
| 会话平均时长 | 30 min | 产品假设 |
| 视频码率 | 8–12 Mbps（1080p60 H.264） | 串流参数默认值 |
| 中继利用率 | 20% 会话走 relay | **待实测**（取决于 NAT 分布） |

### 9.2 控制面 QPS（单副本）

```
WS 心跳 QPS   = 在线设备数 / heartbeat_s
会话操作 QPS  = 峰值会话建立速率 × 每会话请求数（≈8）
DB 写 QPS     ≈ 会话操作 × 3（create/approve/end）+ 审计 × 4
Redis 操作    ≈ 心跳 × 2（presence 续期 + 限流计数）
```

示例：单副本 5,000 在线设备、15s 心跳、峰值 25 会话/秒：

```
心跳 QPS    = 5000 / 15 ≈ 333
会话 DB QPS = 25 × 3 = 75
审计 QPS    = 25 × 4 = 100
DB 总 QPS   ≈ 175（连接池 20 连接足够）
```

**扩容方式**：加副本，不是加机器规格。前提是无状态（ADR-0011）——任何进程内状态都会让扩容失效。

### 9.3 内存与连接

| 项 | 单副本开销 | 说明 |
|---|---|---|
| WS 连接 | 每连接 KB 级（axum 缓冲） | 10k 连接 ≈ 数百 MB |
| 信号队列 | 每条 100–300 B | 必须**有界**，慢客户端丢弃而不是堆积 |
| Redis | presence + 限流键 | 10 万设备 ≈ 数十 MB |
| Postgres 连接 | 每副本 20–50 | 总连接数 ≤ `max_connections` 的 80% |

### 9.4 中继带宽（成本主项）

```
单会话中继带宽（双向）= (视频 kbps + 音频 kbps) × 1000 / 8 × 2  字节/秒
月流量 = 单会话带宽 × 会话时长 × 会话数 × 30 天
```

| 场景 | 单会话双向 | 每天 2 小时 × 100 会话 | 月流量 |
|---|---|---|---|
| 1080p60 12 Mbps | ≈ 3.03 MB/s | ≈ 2.18 TB/天 | ≈ **65 TB/月** |
| 1080p30 6 Mbps | ≈ 1.53 MB/s | ≈ 1.10 TB/天 | ≈ 33 TB/月 |
| 720p30 3 Mbps | ≈ 0.78 MB/s | ≈ 0.56 TB/天 | ≈ 17 TB/月 |

**中继是纯成本项**：产品必须让尽量多的会话走 P2P。打洞由 EasyTier 负责，成功率是核心指标。

### 9.5 怎么测

| 指标 | 方法 | 通过标准 |
|---|---|---|
| DB 查询延迟 | 压 `/sessions` 列表，看 p99 | p99 < 5 ms |
| 控制面 QPS | `oha` 打 `/healthz`（无 DB）与 `/me`（有 DB） | 有 DB ≥ 500 QPS/副本 |
| WS 并发 | 单副本逐步加压到 10k | 不 OOM、不断连 |
| 多副本扇出 | 两个副本互发信令 | 端到端 < 100 ms |
| relay 吞吐 | 两端经 relay 打流 | 达到网卡 60% 以上 |

---

## 10. 多实例架构（目标形态）

> **多实例是默认形态，不是"以后再说"**（[ADR-0011](decisions/0011-data-layer-multi-instance.md)）。
> 下面的阶段 0/1 描述的是**现状**（原型单进程），阶段 2/3 是目标。

### 10.1 阶段 0（现状）：单进程

```
[axum HTTP/WS] ──┬── Postgres（连接池）
                 ├── Redis（presence / 限流 / 扇出 / 锁）
                 └── Relay（进程内 UDP + 分配表；默认关闭）
```

适用：单区域、≤ 数万设备、可接受重启即断线。

### 10.2 阶段 1：读写分离 + 统计外置

| 改动 | 原因 | 阻塞点 |
|---|---|---|
| 审计/统计写异步队列 | 审计是纯追加，不该和会话抢锁 | 无 |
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
| 数据访问 | 已实现（Postgres + sqlx） | 连接池；迁移在 `migrations/`，启动时自动执行（G28 已关闭） |
| 会话状态机 | 已实现（缺 `active`） | 见 7.3 |
| 中继转发 | 已实现（legacy） | 自研 UDP 中继已被 EasyTier relay 取代（第 8 节），代码保留不扩展 |
| 多实例 | 未实现 | 见第 10 节；需先落 Postgres + Redis（G28/G29） |
| 管理后台 | 未实现 | 无接口 |
| 图形验证码 | 未实现 | 注册/登录均需验证码（G17）；不做短信 |
| 限流 | 未实现 | 只有 `AuthRateLimited` 错误码，没有任何限流中间件 |
| 优雅停机 | 已实现 | `with_graceful_shutdown`（ctrl_c / SIGTERM） |
| 备份/恢复 | 未实现 | 目标是 Postgres 每日全量 + WAL 归档，见 [deployment](../operations/deployment.md) |

---

## 12. 2026-11-29 拍板后的服务端变化（目标态）

本节是**目标**，不是现状；现状见第 4 节路由表。

### 12.1 新增接口

| 方法 | 路径 | 认证 | 用途 |
|---|---|---|---|
| POST | `/api/v1/auth/captcha` | 无 | 下发图形验证码（返回 `captcha_id` + PNG base64，TTL 120s，一次性） |
| POST | `/api/v1/auth/register` | 无 | 用户名（或邮箱）+ 密码 + 验证码 |
| POST | `/api/v1/auth/login` | 无 | 用户名或邮箱 + 密码 + 验证码 |
| GET | `/api/v1/client/bootstrap` | 用户或设备 | 接入点列表、EasyTier 入网配置、Sunshine 参数、版本、功能开关、权益位 |
| GET | `/api/v1/devices/code/:code` | 用户 | 按 9 位设备码解析设备（仅同账号） |
| PATCH | `/api/v1/devices/:id/policy` | 用户 | 连接策略：`password` / `unattended` / `approval` + 验证码设置 |
| POST | `/api/v1/devices/:id/pin` | 设备 | 被控端上报 Sunshine 配对 PIN（TTL 120s） |
| GET | `/api/v1/devices/:id/pin` | 用户 | 主控端取用 PIN（一次性） |
| POST | `/api/v1/sessions/:id/verify` | 用户 | 提交连接验证码，通过则 approved |
| GET/POST | `/api/v1/admin/*` | 运营令牌 | 用户、设备、会话、封禁、审计查询、版本发布 |

### 12.2 会话状态机扩展

```
pending ──verify(连接验证码)──► approved
pending ──approve(被控端弹窗)──► approved
pending ──policy=unattended────► approved（服务端直接放行）
pending ──deny─────────────────► rejected
approved ──end/timeout─────────► ended/expired
```

三种连接方式只在"pending → approved"这一段有差别；之后的下发与建连完全一致（第 5 节时序图）。

### 12.3 数据模型新增字段

| 表 | 新增 | 说明 |
|---|---|---|
| `users` | `username`（唯一）、`status`（active/banned） | 用户名登录；封禁即时踢线 |
| `devices` | `device_code`（9 位数字，唯一）、`virtual_ip`、`policy`、`connect_password_hash`、`unattended`、`can_host` | 设备码、固定虚拟 IP、连接策略 |
| `sessions` | `mode`（password/unattended/approval）、`verified_at` | 审计"用什么方式连的" |
| 新表 | `captchas`、`device_pins` | 图形验证码、配对 PIN 中转 |

### 12.4 数据层与多实例（ADR-0011）

| 项 | 目标 | 现状（2026-11-29） |
|---|---|---|
| 数据库 | Postgres + `sqlx` | ✅ 已达成 |
| 数据访问 | 手写 SQL + 编译期校验，不引 ORM | ✅ `query_as::<_, Record>` |
| presence | Redis（Set/Hash + TTL） | ✅ `mark_presence` / `is_online` |
| WS 信令扇出 | Redis pub/sub（按 device 分频道） | ✅ `er:signal:device:<id>`，`multi_instance` 用例 |
| 限流 | Redis 滑动窗口 | ✅ 登录/验证码/设备码/会话验证码四类 |
| 验证码 / 配对 PIN | 无 | Redis String + TTL 120s + 一次性 |
| 分布式锁 | 无 | `SET NX PX`（同设备单连接、PIN 独占） |
| 后台任务 | 每个副本各跑 | Redis 锁选主，避免重复执行 |

### 12.5 中继职责移交

画面/音频/文件走 EasyTier 隧道，NAT 打不通时由 EasyTier 的 relay 节点转发。
本 crate 的 `relay.rs`（UDP tag 分配 + 槽位）保留但**不再是默认路径**，仅用于
legacy 自研会话与诊断回环。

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
