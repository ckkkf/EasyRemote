# 部署与运维手册

> 上游文档：[服务端架构](../architecture/server-architecture.md)（配置、状态机、中继）、[安全模型](../architecture/security.md)（密钥、票据）、[需求基线](../product/requirements.md)。
> 本文面向"要把 EasyRemote 跑起来并长期维护"的人：本地开发、容器化、配置、升级回滚、备份、监控、故障排查、中继成本。
>
> 核实基准：2026-11-28 工作树（提交 `5472c89` 之后）。**重要**：仓库现在**有** Dockerfile、docker-compose.yml、
> systemd user unit 模板、launchd LaunchAgent 模板与 `deploy/install.sh`，但**没有任何签名或公证产物**：
> 仓库里没有 Developer ID 证书，本机也从未执行过 `codesign` / `notarytool`。第 12 节把"已有"与"未做"分开写清楚。

## 目录

- [1. 现状一览](#1-现状一览)
- [2. 本地开发启动](#2-本地开发启动)
- [3. 容器化部署（未实现）](#3-容器化部署未实现)
- [4. 配置项表](#4-配置项表)
- [5. 升级与回滚](#5-升级与回滚)
- [6. 备份与恢复（SQLite）](#6-备份与恢复sqlite)
- [7. 监控指标](#7-监控指标)
- [8. 故障排查手册](#8-故障排查手册)
- [9. 自建中继带宽成本估算](#9-自建中继带宽成本估算)
- [10. 上线检查清单](#10-上线检查清单)
- [11. 已知不一致](#11-已知不一致)
- [12. 安装、签名与公证](#12-安装签名与公证)
- [13. 本机自检、双机演练与验收报告](#13-本机自检双机演练与验收报告)

---

## 1. 现状一览

| 能力 | 状态 | 证据/说明 |
|---|---|---|
| 构建（workspace） | ✅ 可用 | `cargo build --workspace`；CI 三平台（`.github/workflows/ci.yml`） |
| 服务端二进制 | ✅ 可用 | `er-server --config <path>` |
| 主机守护进程 `er-hostd` | ✅ 可用（同机双进程实测） | `er-hostd --config <path>`；`scripts/drill_two_hosts.sh` 实跑（见 13.2） |
| 控制端 `er-control` | ✅ 可用（同机双进程实测） | `er-control --config <path> connect --device <id\|name>` |
| 本机自检 `er-cli doctor` | ✅ 可用 | 权限/ffmpeg/STUN/控制面/中继逐项探测；见 13.1 |
| 一键本机验收 `scripts/acceptance.sh` + `er-cli acceptance-report` | ✅ 可用（本机实测 PASS） | doctor → selftest → drill → 报告；覆盖写 `docs/operations/acceptance-report.md`，见 13.3 |
| Web 控制台 | ✅ 可构建 | `apps/web`（Vite + React），`npm run build` |
| Dockerfile / compose | ⚠️ 文件已提供、未构建验证 | `deploy/Dockerfile`、`deploy/docker-compose.yml`；本机未真正 `docker build` |
| systemd / LaunchAgent unit | ⚠️ 模板已提供、未实跑 | `deploy/systemd/easyremote-host.service`（未在 Linux 上 enable）、`deploy/launchd/com.easyremote.hostd.plist`（`plutil -lint` 通过，未 bootstrap） |
| 签名 / 公证 | ❌ 未做 | 无证书、无 notarytool 提交；见第 12 节 |
| 安装脚本 | ✅ `deploy/install.sh` | 复制二进制 + 0600 配置模板；不签名 |
| 数据库迁移工具 | ⚠️ 内置 | 启动时按 `PRAGMA user_version` 自动迁移（仅 v1） |
| 指标导出 | ❌ 未实现 | 只有 `/healthz` 与 tracing 日志 |
| 备份脚本 | ❌ 未实现 | 需手工（见第 6 节） |
| 健康检查端点 | ✅ | `GET /api/v1/healthz` |

---

## 2. 本地开发启动

### 2.1 前置

| 依赖 | 版本 | 用途 |
|---|---|---|
| Rust | stable（MSRV 1.82；CI 用 1.95） | 编译 |
| Node.js | ≥ 20（仓库内 `package-lock.json` 已锁定） | Web 控制台 |
| ffmpeg | ≥ 5.0 | 采集/编解码（客户端需要；服务端不需要） |
| SQLite | 由 `rusqlite` 的 `bundled` 特性静态编译 | 无需系统安装 |
| libopus | 可选（CI 会装，用于 Opus 音频） | `apt install libopus-dev` / `brew install opus` |

### 2.2 启动服务端

```bash
# 1) 准备配置（开发用示例，密钥是占位）
cp deploy/server.example.json /tmp/er-server.json

# 2) 构建并运行
cargo run -p er-server -- --config /tmp/er-server.json

# 或 release
cargo build --release -p er-server
./target/release/er-server --config /tmp/er-server.json
```

预期日志（字段名来自 `tracing`）：

```
INFO easyremote_server: relay socket bound bind=0.0.0.0:3479 endpoint=127.0.0.1:3479
INFO easyremote_server: easyremote-server started listen=127.0.0.1:8787 database=data/easyremote.db relay=127.0.0.1:3479
```

自检：

```bash
curl -s localhost:8787/api/v1/healthz | jq
# {"status":"ok","version":"0.1.0","uptime_secs":3,"database":"ok"}

curl -s localhost:8787/api/v1/version | jq
curl -s localhost:8787/api/v1/config  | jq
```

### 2.3 最小可用演练（curl）

```bash
BASE=http://127.0.0.1:8787/api/v1

# 注册
curl -s -X POST $BASE/auth/register -H 'content-type: application/json' \
  -d '{"email":"a@example.com","password":"correct horse battery","display_name":"Alice"}' > /tmp/tok.json
AT=$(jq -r .access_token /tmp/tok.json)

# 注册一台设备（public_key 必须是 base64 的 32 字节 Ed25519 公钥）
curl -s -X POST $BASE/devices -H "authorization: Bearer $AT" -H 'content-type: application/json' \
  -d '{"name":"MacBook","public_key":"<base64-32B>","capabilities":{"platform":"macos","os_version":"15.0","arch":"aarch64","app_version":"0.1.0","can_host":true,"can_control":true,"capture_backends":["avfoundation"],"encoders":[],"decoders":["h264"],"audio_capture":false,"audio_playback":true,"clipboard_text":true,"clipboard_image":false,"file_transfer":true,"gamepad":false,"multiple_displays":false,"hardware_cursor":true}}'

# 列表
curl -s $BASE/devices -H "authorization: Bearer $AT" | jq
```

> 注意：`Capabilities` 的字段必须齐全（`deny_unknown_fields` + 默认值来自 `#[serde(default)]`，缺字段会用默认值，多余字段会 400）。

### 2.4 启动 Web 控制台

```bash
cd apps/web
npm ci            # 或 npm install
npm run dev       # Vite dev server（默认 5173）
npm run typecheck # tsc --noEmit
npm test          # vitest run
npm run e2e       # playwright（需要先起服务端）
```

Web 端需要通过环境/配置指向控制面：见 `apps/web/src/api/http.ts` 的 `apiBaseUrl()`（默认同源或 `VITE_` 变量，具体以代码为准）。跨域时需要服务端允许 CORS（当前 `tower-http` 的 `cors` 特性在依赖里，但 `routes/mod.rs` **没有**挂 CORS 层 → 跨域会被浏览器拦截；本地开发建议用 Vite 代理）。

### 2.5 跑测试

```bash
cargo test --workspace            # 全部单测 + 集成测试（服务端用内存库）
cargo test -p er-server           # 控制面 + WS + 中继
cargo test -p er-media            # 需要 ffmpeg；pipeline_e2e 会真编真解
cargo test -p er-agent            # session_e2e：回环 UDP + 真文件
```

### 2.6 CLI（占位）

```bash
cargo run -p er-cli
# 输出：easyremote 0.1.0
```

它已依赖 `er-agent`/`er-net`/`er-files`，但 `main.rs` 未接线（`selftest::run` 就在 `er-agent` 里，接上去即可做"安装后自检"）。

---

## 3. 容器化部署（未实现）

### 3.1 现状

- `deploy/` 只有 `server.example.json`；
- ADR-0003 提到的 `deploy/docker-compose.yml` **不存在**（见本文第 11 节"已知不一致"）；
- 没有镜像构建、没有健康检查探针配置、没有数据卷约定。

### 3.2 建议的 Dockerfile（可直接用）

```dockerfile
# 多阶段：builder 编译，runtime 只带二进制与 CA
FROM rust:1.95-slim AS builder    # 与 CI 一致；若该 tag 尚不存在，用 rust:1-slim
WORKDIR /src
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config libssl-dev && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates
RUN cargo build --release -p er-server

FROM debian:bookworm-slim
RUN useradd -r -u 10001 -m er && apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl \
 && rm -rf /var/lib/apt/lists/*
COPY --from=builder /src/target/release/er-server /usr/local/bin/er-server
USER er
WORKDIR /home/er
EXPOSE 8787/tcp 3479/udp
ENV ER_SERVER_BIND=0.0.0.0:8787 \
    ER_SERVER_DB_PATH=/data/easyremote.db \
    ER_SERVER_RELAY_BIND=0.0.0.0:3479
VOLUME ["/data"]
HEALTHCHECK --interval=15s --timeout=3s --retries=3 \
  CMD curl -fsS http://127.0.0.1:8787/api/v1/healthz || exit 1
ENTRYPOINT ["/usr/local/bin/er-server"]
CMD ["--config", "/etc/easyremote/server.json"]
```

注意：

- `ticket_secret`/`jwt_secret` **不要**写进镜像；用环境变量或挂载配置文件。
- 若使用环境变量，目前只覆盖部分字段（见第 4 节"环境变量"列），`heartbeat_ms` 等必须进配置文件。
- UDP 3479 必须显式暴露（`-p 3479:3479/udp`），否则中继不可用。

### 3.3 建议的 compose（可直接用）

```yaml
services:
  easyremote:
    build: .
    image: easyremote/server:0.1.0
    restart: unless-stopped
    ports:
      - "8787:8787/tcp"
      - "3479:3479/udp"
    environment:
      ER_SERVER_BIND: "0.0.0.0:8787"
      ER_SERVER_DB_PATH: "/data/easyremote.db"
      ER_SERVER_RELAY_BIND: "0.0.0.0:3479"
      ER_SERVER_RELAY_ENDPOINT: "relay.example.com:3479"
      ER_SERVER_JWT_SECRET: "${ER_JWT_SECRET:?set ER_JWT_SECRET}"
      ER_SERVER_TICKET_SECRET: "${ER_TICKET_SECRET:?set ER_TICKET_SECRET}"
      ER_SERVER_LOG_JSON: "true"
    volumes:
      - er-data:/data
      - ./server.json:/etc/easyremote/server.json:ro
    healthcheck:
      test: ["CMD", "curl", "-fsS", "http://127.0.0.1:8787/api/v1/healthz"]
      interval: 15s
      timeout: 3s
      retries: 3
volumes:
  er-data:
```

> `relay_endpoint` 必须写成**公网可达**地址；留空时若 `relay_bind` 是 `0.0.0.0`，服务端会通告 `127.0.0.1:<port>`，客户端拿到后必然连不上（`relay.rs::advertised_endpoint` 的注释已说明这是"本地开发兜底"）。

### 3.4 反向代理要点

| 项 | 要求 |
|---|---|
| TLS | 必须（客户端令牌与票据都走这里） |
| `Upgrade`/`Connection` 头 | 必须透传，否则 `/api/v1/ws` 握手失败 |
| 读超时 | ≥ 心跳间隔（15s）+ 余量；建议 75s |
| body 上限 | 与 `tower-http` 的 limit 一致；候选提交最多 32 条，不需要大 body |
| `X-Forwarded-For` | 由代理设置（审计用；服务端只取首段并截断） |
| UDP | 中继**不能**走 HTTP 反代，需独立公网 UDP 端口 |

---

## 4. 配置项表

配置文件 JSON，未知字段会被拒绝（启动失败，`ER-9003`）。优先级：默认值 < 文件 < 环境变量。

| 字段 | 默认 | 校验 | 环境变量 | 运维提示 |
|---|---|---|---|---|
| `bind` | `127.0.0.1:8787` | SocketAddr | `ER_SERVER_BIND` | 容器内用 `0.0.0.0:8787` |
| `db_path` | `data/easyremote.db` | 非空 | `ER_SERVER_DB_PATH` | 放持久卷；目录会自动创建 |
| `jwt_secret` | 空（必填） | ≥16 字节 | `ER_SERVER_JWT_SECRET` | 32 字节随机；**轮换即全员掉线** |
| `ticket_secret` | 空（必填） | ≥16 字节且 ≠ jwt | `ER_SERVER_TICKET_SECRET` | 同时是配对码 HMAC 与中继令牌密钥 |
| `relay_bind` | `0.0.0.0:3479` | SocketAddr | `ER_SERVER_RELAY_BIND` | UDP，必须公网可达 |
| `relay_endpoint` | null | — | `ER_SERVER_RELAY_ENDPOINT` | **生产必填**（写公网域名:端口） |
| `relay_enabled` | `true` | — | `ER_SERVER_RELAY_ENABLED` | 关掉后 `/relay` 返回 `ER-3004` |
| `session_ttl` | 3600 | 30..604800 | `ER_SERVER_SESSION_TTL` | 单次会话最长寿命 |
| `ticket_ttl` | 120 | 5..=session_ttl | `ER_SERVER_TICKET_TTL` | 太小会导致"审批后连不上" |
| `access_token_ttl` | 900 | 30..86400 | — | 越短越安全，越长越省刷新 |
| `refresh_token_ttl` | 2592000 | 60..31536000 | — | 30 天 |
| `pairing_ttl` | 300 | 30..3600 | — | 配对码有效期 |
| `require_approval` | true | — | `ER_SERVER_REQUIRE_APPROVAL` | 关掉=自动批准（危险，仅内网演示） |
| `relay_allocation_ttl` | 1800 | 1..86400 | — | 中继 tag 寿命 |
| `relay_max_kbps` | 0 | ≤1000000 | — | **只下发不限速**（见架构文档 8.3） |
| `heartbeat_ms` | 15000 | 1000..120000 | — | 下发给客户端的建议值 |
| `log_level` | info | 非空 | `ER_SERVER_LOG_LEVEL` | 生产建议 `info`，排障临时 `debug` |
| `log_json` | false | — | `ER_SERVER_LOG_JSON` | 采集到 ELK/Loki 时开 |

生成密钥：

```bash
openssl rand -base64 48   # 取前 32+ 字节，分别给 jwt 与 ticket
```

`RUST_LOG` 会覆盖 `log_level`（`logging::init` 里 `EnvFilter::try_from_default_env()` 优先）。

---

## 5. 升级与回滚

### 5.1 升级步骤（单机）

```bash
# 1) 备份（见第 6 节）
sqlite3 data/easyremote.db ".backup '/backup/er-$(date +%F-%H%M).db'"

# 2) 拉新二进制（或新镜像），保持配置与密钥不变
# 3) 优雅停机：SIGTERM（服务端有 graceful shutdown）
kill -TERM $(pgrep -f 'er-server --config')

# 4) 启动新版本
./target/release/er-server --config /etc/easyremote/server.json

# 5) 验证
curl -fsS localhost:8787/api/v1/healthz
```

### 5.2 兼容性矩阵

| 变更 | 是否可热升级 | 影响 |
|---|---|---|
| 新增配置字段（有默认值） | ✅ | 旧配置文件仍能加载 |
| 删除/重命名配置字段 | ❌ | 旧文件会因 `deny_unknown_fields` 启动失败 → 必须同时更新配置 |
| `SCHEMA_VERSION` 提升 | ⚠️ 单向 | 迁移只向上；回滚旧二进制会看到"未来版本"的库（旧代码不检查版本，可能读错列） |
| `jwt_secret` 轮换 | ⚠️ | 所有访问令牌立即失效（用户需重新登录） |
| `ticket_secret` 轮换 | ⚠️ | 所有进行中的会话票据失效；配对码也失效（同一密钥） |
| 协议版本提升（`PROTOCOL_VERSION`） | ❌ | `is_compatible` 只接受 1..=当前，旧客户端会被 `ER-4008` 拒绝 |

### 5.3 回滚

```bash
# 1) 停新版本
kill -TERM $(pgrep -f 'er-server --config')

# 2) 还原数据库（如果新版本已迁移且不兼容）
cp /backup/er-2026-11-28-1200.db data/easyremote.db
rm -f data/easyremote.db-wal data/easyremote.db-shm   # 关键：清掉 WAL/SHM

# 3) 启动旧二进制（配置需回退到旧字段集）
```

**回滚前必须确认**：新版本是否写过新表/新列。当前只有 `SCHEMA_VERSION=1`，所以"回滚"在 v1 内部是安全的；一旦引入 v2 迁移，就必须写"向下不兼容"的说明并强制备份。

### 5.4 滚动升级（多实例，未实现）

需要先完成 [服务端架构](../architecture/server-architecture.md) 第 10 节的阶段 2/3（presence 外置、中继独立）。在那之前，多实例部署会出现：

- 同一账号的两台设备连到不同实例 → 互相看不到 presence；
- 会话审批的 `hub.send` 发不到对端实例 → 审批"成功"但对端收不到 `SessionState`；
- 中继分配只在本实例有效。

---

## 6. 备份与恢复（SQLite）

### 6.1 为什么不能直接 `cp`

服务端开了 WAL（`journal_mode=WAL`，best-effort）。运行中直接拷贝 `.db` 会得到"缺少 WAL 内容"的不一致快照。三种正确做法：

| 方法 | 命令 | 适用 |
|---|---|---|
| 在线备份 API | `sqlite3 db ".backup '/backup/x.db'"` | 推荐，热备且一致 |
| 导出 | `sqlite3 db "VACUUM INTO '/backup/x.db'"` | 生成紧凑副本（需要额外磁盘） |
| 停机拷贝 | 停服务 → 拷 `.db`+`-wal`+`-shm` | 可接受短停机时最简单 |

### 6.2 备份脚本（建议）

```bash
#!/usr/bin/env bash
set -euo pipefail
DB="${DB:-data/easyremote.db}"
DEST="${DEST:-/backup}"
STAMP=$(date +%F-%H%M%S)
mkdir -p "$DEST"
sqlite3 "$DB" ".backup '$DEST/er-$STAMP.db'"
sqlite3 "$DEST/er-$STAMP.db" "PRAGMA integrity_check;" | grep -qx ok
# 保留 14 天
find "$DEST" -name 'er-*.db' -mtime +14 -delete
```

### 6.3 恢复

```bash
kill -TERM $(pgrep -f 'er-server --config')
cp /backup/er-2026-11-28-120000.db data/easyremote.db
rm -f data/easyremote.db-wal data/easyremote.db-shm
./target/release/er-server --config /etc/easyremote/server.json
```

### 6.4 RPO / RTO 建议

| 项 | 建议 | 说明 |
|---|---|---|
| RPO | ≤ 24h（每日全量）或 ≤ 15min（每小时 + WAL 归档） | 账号/设备/审计丢失影响大；会话本身可重建 |
| RTO | ≤ 30min | 单机 + 冷备即可 |
| 异地副本 | 建议开启 | 中继与控制面可分离部署，见第 9 节 |
| 密钥备份 | `jwt_secret`/`ticket_secret` 单独保管 | 丢了 = 全员重新登录 + 所有票据/配对失效 |

---

## 7. 监控指标

### 7.1 现有信号

| 信号 | 位置 | 说明 |
|---|---|---|
| `GET /api/v1/healthz` | `routes/meta.rs` | `status` 取 `ok` 或 `degraded`；`database` 取 `ok` 或 `unavailable`；另含 `uptime_secs`；**HTTP 恒 200** |
| 启动日志 | `main.rs` | `listen`/`database`/`relay` |
| 审计日志 | `audit_log` 表 + tracing | 敏感操作 |
| 中继计数 | `RelayStatsSnapshot`（无出口） | 需要接出来 |
| WS 连接数 | `Hub::online_count()`（无出口） | 需要接出来 |

### 7.2 建议接入的指标（未实现）

| 指标 | 类型 | 计算 | 来源 |
|---|---|---|---|
| `er_ws_online_devices` | gauge | `hub.online_count()` | 新增 `/metrics` |
| `er_ws_messages_total{direction}` | counter | 收发计数 | ws 层埋点 |
| `er_sessions{state}` | gauge | `SELECT state, count(*) FROM sessions GROUP BY state` | DB 定时查询 |
| `er_relay_forwarded_bytes_total` | counter | `RelayStatsSnapshot.bytes_forwarded` | relay |
| `er_relay_dropped_total{reason}` | counter | 5 个 dropped 计数 | relay |
| `er_relay_allocations` | gauge | `allocation_count()` | relay |
| `er_http_requests_total{route,status}` | counter | `tower_http` 中间件 | axum |
| `er_db_busy_seconds` | counter | 包装 `db::call` 计时 | db |
| `er_session_create_failures_total{code}` | counter | 按 `ErrorCode` 分桶 | service |

### 7.3 告警阈值（建议）

| 条件 | 级别 | 含义 |
|---|---|---|
| `healthz.database != ok` 持续 60s | P1 | DB 不可用 |
| `er_ws_online_devices` 5 分钟内下降 >50% | P1 | 大面积掉线（中继/网络/发布事故） |
| `er_relay_dropped_total{dropped_spoofed}` 快速增长 | P2 | 有人在扫 tag / 地址漂移 |
| `er_db_busy_seconds` 增长斜率异常 | P2 | 慢查询或锁竞争 |
| 磁盘使用 > 80% | P2 | 审计/候选表未清理 |

### 7.4 日志采集

- 生产开 `log_json=true`，字段可直接进 Loki/ELK；
- 不要采 `debug`（会包含大量网络细节）；
- 审计日志与业务日志分离：审计在 DB 里，业务在 stderr/stdout。

---

## 8. 故障排查手册

### 8.1 启动类

| 现象 | 可能原因 | 处理 |
|---|---|---|
| 退出码 1 + `ER-9004` | 没传 `--config` | `er-server --config <path>` |
| `ER-9003` + "invalid configuration" | JSON 语法错/未知字段 | 用 `deploy/server.example.json` 做基线比对 |
| `ER-9003` + "jwt_secret must be at least 16 bytes" | 密钥太短/没配 | 生成 32 字节随机 |
| `ER-9003` + "must differ" | 两个 secret 相同 | 分开设置 |
| `ER-9003` + "cannot bind" | 端口被占 | `lsof -iTCP:8787`；或改 `bind` |
| `ER-3004` "cannot bind relay socket" | UDP 3479 被占 / 无权限 | `lsof -iUDP:3479`；容器需暴露 UDP |
| `ER-9002` "cannot open database" | 目录不可写 | 检查 `db_path` 父目录权限/卷挂载 |

### 8.2 认证与设备

| 现象 | 错误码 | 原因 | 处理 |
|---|---|---|---|
| 登录失败 | `ER-1001` | 邮箱不存在或口令错（故意不区分） | 检查大小写/空格；确认账号已注册 |
| 令牌过期 | `ER-1002` | access 过期（默认 15 分钟） | 用 refresh 换新 |
| 令牌无效 | `ER-1003` | 格式错/密钥轮换后旧令牌 | 重新登录 |
| refresh 重用 | `ER-1004` | 同一条 refresh 被用两次（可能被盗） | 整个家族已撤销 → 重新登录 |
| 邮箱已占用 | `ER-1007` | 重复注册 | 直接登录 |
| WS 被拒 | `ER-1008` | 升级时没带设备令牌 | 先 `POST /devices` 拿 token，WS 用设备令牌 |
| 设备不存在 | `ER-2001` | ID 错/不属于该账号（服务端故意混淆） | 用 `GET /devices` 核对 |
| 设备离线 | `ER-2002` | 目标没有 WS 连接（且 `require_approval=false`） | 让被控端先上线 |
| 设备已撤销 | `ER-2003` | `devices.revoked=1`（**当前没有 API 会置位**，仅保留语义） | 目前只能走"删除设备"（硬删除 → 令牌变成未知，报 `ER-1003`） |
| 配对码错 | `ER-2006` | 输入错/已作废 | 重新申请 |
| 配对过期 | `ER-2007` | > 300s | 重新申请 |
| 配对尝试过多 | `ER-2009` | ≥5 次 | 重新申请（旧码作废） |

### 8.3 会话

| 现象 | 错误码 | 原因 | 处理 |
|---|---|---|---|
| 会话不存在 | `ER-4001` | ID 错/已被清理 | 核对 |
| 会话过期 | `ER-4002` | 超过 `session_ttl` 或已终态 | 重新创建 |
| 会话已活跃 | `ER-4003` | 对已 `approved` 的会话重复审批 | 不要重试审批 |
| 被对端拒绝 | `ER-4004` | 被控端点了拒绝 | 看审计 detail 的 reason |
| 票据无效 | `ER-4005` | 票据被改/密钥不匹配 | 重新审批 |
| 权限不足 | `ER-4006` | 设备不是参与方/目标不能当被控端/会话未审批 | 检查 `mode` 与 `can_host` |
| 握手失败 | `ER-4007` | prologue 不一致/网络不通/静态密钥不匹配 | 见 8.4 |
| 版本不匹配 | `ER-4008` | 客户端协议版本 ≠ 1，或**请求体不合法**（BAD_REQUEST 复用此码） | 先看 `detail` 字段；升级客户端 |

### 8.4 网络与媒体

| 现象 | 错误码 | 原因 | 处理 |
|---|---|---|---|
| 无可用候选对 | `ER-3001` | 双方都只有 host 候选且不在同网 | 配 STUN；或启用中继 |
| STUN 超时 | `ER-3002` | UDP 被封 / 服务器不可达 | 换 STUN；确认出站 UDP |
| 打洞失败 | `ER-3003` | 对称 NAT / 防火墙 | 走中继（当前需手工/未自动） |
| 中继不可用 | `ER-3004` | `relay_enabled=false` 或未绑定 | 启动中继；检查 UDP 端口 |
| 中继拒绝 | `ER-3005` | tag 不匹配/来源不是中继/回显自身 | 重新 `POST /relay`；检查 `relay_endpoint` |
| 地址族不支持 | `ER-3006` | 纯 IPv6 与纯 IPv4 互通 | 双栈或中继 |
| 会话不匹配 | `ER-3007` | 数据报的 `session_tag` 与本地不同（串会话/旧包） | 重建会话 |
| 包认证失败 | `ER-3008` | 密钥不一致/被篡改/重放 | 检查票据是否一致；网络中间设备是否改写 UDP |
| MTU 超限 | `ER-3009` | 单帧过大/分片超限 | 降分辨率/码率 |
| 路径劣化 | `ER-3010` | RTT/丢包超阈值（定义在 `HealthMonitor`） | 切中继（未自动） |
| 采集无权限 | `ER-5001` | macOS 屏幕录制未授权 | 系统设置 → 隐私与安全 → 屏幕录制 |
| 采集不可用 | `ER-5002` | 显示休眠/会话切换/设备被占用 | 唤醒屏幕后重试 |
| 显示不存在 | `ER-5003` | 显示器拔掉/序号越界 | 重新枚举 |
| 编码器不可用 | `ER-5004` | ffmpeg 缺编码器 | 运行 `ffmpeg -encoders` 查看是否含 h264 系列 |
| 编码失败 | `ER-5005` | 子进程崩/背压超限（90 帧） | 降分辨率/查 stderr |
| 解码器不可用/失败 | `ER-5006`/`ER-5007` | 非 H.264 码流/SPS 缺失 | 从关键帧开始发 |
| 格式不支持 | `ER-5008` | 非 H.264 输入 | 同上 |
| 参数不支持 | `ER-5009` | fps/分辨率/码率越界、奇数尺寸 | 按校验范围修正 |

### 8.5 文件、剪贴板、输入

| 现象 | 错误码 | 原因 | 处理 |
|---|---|---|---|
| 文件访问被拒 | `ER-6001` | 权限/沙箱外 | 检查接收目录权限 |
| 文件不存在 | `ER-6002` | 发送端路径失效 | 重新选择 |
| 已存在 | `ER-6003` | 冲突策略为 `skip` | 改 `rename`/`overwrite` |
| 路径非法 | `ER-6004` | `..`/绝对路径/设备名/符号链接 | 换文件名 |
| 文件过大 | `ER-6005` | 超过 `max_file_size`（默认 16 GiB） | 调 `ReceiverConfig` |
| 空间不足 | `ER-6006` | 磁盘满 | 清理 |
| 哈希不匹配 | `ER-6007` | 传输中被篡改/发送端读到变化中的文件 | 重传 |
| 传输中止/超时 | `ER-6008`/`ER-6009` | 取消 / 对端静默（30s） | 重试（可续传） |
| 块乱序 | `ER-6010` | 块头/长度损坏 | 重传该区间 |
| 剪贴板同步关闭 | `ER-7001` | 配置关闭 | 打开 `SyncConfig.enabled` |
| 剪贴板权限拒绝 | `ER-7002` | `ClipboardPermission` 默认拒绝 | 本地授权 |
| 剪贴板过大 | `ER-7003` | > 512 KiB | 截断或改用文件传输 |
| 剪贴板格式不支持 | `ER-7004` | 非纯文本/含 NUL/摘要不符 | 改用文本 |
| 输入权限拒绝 | `ER-8001` | macOS 辅助功能未授权 / Linux `/dev/uinput` 无权限 | 授权后重启客户端 |
| 注入失败 | `ER-8002` | 平台 API 失败（UIPI/会话隔离） | 同权限运行 |
| 不支持的事件 | `ER-8003` | 触摸/手柄未实现 | 用键鼠 |
| 输入限速 | `ER-8004` | 超过 1000 eps | 降低采样/关掉"高频鼠标" |

### 8.6 内部

| 现象 | 错误码 | 处理 |
|---|---|---|
| 内部错误 | `ER-9001` | 看 `detail` 与服务端日志；通常是 bug |
| 存储错误 | `ER-9002` | 检查磁盘/权限/锁；`busy_timeout=5s` 超时会报此码 |
| 配置无效 | `ER-9003` | 按消息修正字段 |
| 配置缺失 | `ER-9004` | 缺文件/缺字段 |
| 版本不支持 | `ER-9005` | 降/升客户端 |
| 未实现 | `ER-9006` | 功能未做（如 Web 文件接口、Windows 剪贴板） |
| 已取消 | `ER-9007` | 用户取消，可忽略 |

### 8.7 中继专项排查

```bash
# 1) 端口在听吗
lsof -iUDP:3479

# 2) 客户端拿到的 endpoint 是什么
curl -s -X POST $BASE/sessions/$SID/relay -H "authorization: Bearer $AT" | jq .endpoint

# 3) 从外部能不能打进去（另一台机器）
nc -u -v relay.example.com 3479

# 4) 服务端日志看分配与丢弃
journalctl -u easyremote -f | grep -E 'relay (allocation|slot|forward)'
```

常见原因：

| 现象 | 原因 |
|---|---|
| 客户端连不上中继 | `relay_endpoint` 写了 `127.0.0.1` 或内网地址 |
| 分配成功但无流量 | 两端 slot 都用了同一个值（`er-net` 与 `er-server` 的 0/1 语义相反，见 [network-architecture](../architecture/network-architecture.md) 6.1） |
| 大量 `dropped_unknown_tag` | 分配过期（1800s）或进程重启 |
| 大量 `dropped_spoofed` | 客户端 NAT 重绑定（源端口变了）→ 需要重新分配 |
| `dropped_unpaired` | 只有一端发包（另一端还没建好或已退出） |

---

## 9. 自建中继带宽成本估算

### 9.1 公式

```
单会话出向带宽(B/s) = (video_kbps + audio_kbps) × 1000 / 8
中继双向总流量       = 单会话出向 × 2（一进一出）× 会话时长 × 会话数
月流量(TB)           = 双向总流量 × 30 / 1e12
```

### 9.2 参数假设（**全部待实测**）

| 参数 | 假设值 | 说明 |
|---|---|---|
| 视频码率 | 8 Mbps（1080p60 中等画质） | 生产会按网络自适应下调 |
| 音频码率 | 128 kbps | AAC |
| 单会话日均时长 | 30 min | 远控典型值 |
| 中继占比 | 20% | 取决于 NAT 类型分布与打洞成功率 |
| 峰值并发 | 见下表 | — |

### 9.3 场景

| 场景 | 日活设备 | 日会话数 | 中继会话/日 | 单会话 30min 双向 | 日流量 | **月流量** |
|---|---|---|---|---|---|---|
| 小规模自用 | 50 | 100 | 20 | ≈ 3.66 GB | ≈ 73 GB | ≈ **2.2 TB** |
| 团队/小客户 | 1,000 | 3,000 | 600 | ≈ 3.66 GB | ≈ 2.2 TB | ≈ **66 TB** |
| 中型 | 20,000 | 60,000 | 12,000 | ≈ 3.66 GB | ≈ 44 TB | ≈ **1.3 PB** |

> 单会话 30min @ (8 Mbps + 128 kbps) ≈ (8.128e6 / 8) × 1800 ≈ 1.83 GB 单向，双向 ≈ 3.66 GB。

### 9.4 成本模型（价格是**假设**，需按供应商询价）

| 项 | 假设单价 | 小规模 | 团队 | 中型 |
|---|---|---|---|---|
| 出向流量 | $0.01/GB（云厂商常见区间） | $22/月 | $660/月 | $13,000/月 |
| 或：固定带宽 VPS | $5/TB（大流量包） | $11/月 | $330/月 | $6,500/月 |
| 或：独享带宽（1Gbps 不限流） | $300–800/月/台 | 1 台 | 1–2 台 | 10+ 台 |
| 计算实例 | $20/月（2c4g） | $20 | $40 | $400+ |

**控制成本的三条杠杆**（按效果排序）：

1. **提高 P2P 成功率**：中继占比从 20% 降到 10% = 成本直接减半。这是最有效的优化，也是 [network-architecture](../architecture/network-architecture.md) 把"打洞成功率"列为核心指标的原因。
2. **码率自适应**：8 Mbps → 4 Mbps，流量减半（画质下降可感知，但可接受）。
3. **中继限速与配额**（`relay_max_kbps` 目前只下发不执行）：商业化必须实现，否则单个用户可耗尽带宽。

### 9.5 与竞品的差异（不要照抄宣传）

竞品普遍"免费 + 会员限速"。EasyRemote 若要自建，必须先把 `relay_max_kbps` 做成真限速，否则无法给出有意义的套餐。

---

## 10. 上线检查清单

- [ ] `jwt_secret`/`ticket_secret` 为 32 字节随机且互不相同；不写在镜像/仓库里
- [ ] `relay_endpoint` 为公网可达地址；UDP 3479 已放行
- [ ] TLS 已配置；HTTP 自动跳转 HTTPS；WS 的 `Upgrade` 头可透传
- [ ] `bind` 不暴露到公网（只经反代）
- [ ] `db_path` 在持久卷；目录权限仅服务账号可写
- [ ] 备份任务已配置并**演练过恢复**
- [ ] `log_json=true` 且日志已接入采集
- [ ] `/healthz` 已接探针（注意：恒 200，需看 body）
- [ ] 审计表增长有监控/归档计划
- [ ] 已知缺口已告知使用方：多实例不可用、指标未导出、中继未限速、无管理后台

---

## 11. 已知不一致（文档 vs 代码）

| 文档说法 | 代码事实 | 处理建议 |
|---|---|---|
| ADR-0003 提到 `deploy/docker-compose.yml` 单容器运行 | 文件现已存在（与本文 3.3 一致），但未做过 `docker build`/`docker compose up` 验证 | 发布前补一次真实构建，或把 ADR 措辞降为"设计" |
| ADR-0001 提到 `crates/er-agent/tests/session_e2e.rs` 验证端到端 | 文件存在，但**没有**"6 平台客户端"与"安装包" | ADR 的"验证"段应限定为"库层回环验证" |
| `er-proto/src/media.rs` 注释称密文由 `er-transport` 产生 | 无此 crate；实际是 `er-net::media_transport` | 修正注释 |
| 客户端 `ClientConfig` 有 `probe_interval_ms`/`relay_fallback` 等字段 | 无代码读取 | 文档中标"预留"，或在实现选路后再宣称可配 |
| 本文早先写 "没有 Dockerfile / compose / systemd / 安装脚本" | 现有 `deploy/Dockerfile`、`docker-compose.yml`、systemd unit、launchd plist、`install.sh` | 已在本轮修正第 1 节与第 12 节；镜像构建与 unit 加载仍未实跑 |

---

## 12. 安装、签名与公证

### 12.1 deploy/install.sh（已实现，本机实测）

只做两件事：把二进制复制到目标目录，写 0600 的配置模板。**不编译、不签名、不公证、不授予权限。**

```bash
./deploy/install.sh --prefix "$HOME/.local"          # macOS 还会渲染 LaunchAgent
./deploy/install.sh --prefix /opt/easyremote --no-launchagent
./deploy/install.sh --dry-run                        # 只打印将要做的事
```

默认值：`--from target/debug`、`--prefix $HOME/.local`、`--bindir $PREFIX/bin`、
`--configdir $HOME/.config/easyremote`（给了 `--prefix` 时改为 `$PREFIX/etc/easyremote`，
避免把凭据写进调用者真实 home）。

本机实测（macOS 14，提交 `5472c89`）：

```text
EasyRemote install
  binaries : target/debug -> /tmp/er-install-test/bin
  configs  : /tmp/er-install-test/etc/easyremote (mode 0600)
  installed .../bin/er-hostd   sha256=f7bba0a61d8dcd99...
  installed .../bin/er-control sha256=3574357b927e744e...
  installed .../bin/er-cli     sha256=250f8aa7f97824f2...
  installed .../bin/er-server  sha256=e8a66894f57cf879...
  wrote .../etc/easyremote/hostd.json (0600)
  wrote .../etc/easyremote/control.json (0600)
  wrote .../etc/easyremote/server.json (0600) - replace the dev secrets before use
```

校验：`stat -f '%Sp'` 显示三个配置均为 `-rw-------`；`hostd.json` 由
`er-hostd --print-config` 生成，所以不会和配置结构漂移；已存在的文件**不覆盖**。

### 12.2 systemd user unit（模板已提供，未在 Linux 实跑）

`deploy/systemd/easyremote-host.service`：

```bash
systemctl --user daemon-reload
systemctl --user enable --now easyremote-host.service
systemctl --user status easyremote-host.service
journalctl --user -u easyremote-host.service -f
```

要点：`Type=simple`、`Restart=on-failure` + `StartLimitBurst=5`（防崩溃循环）、
`NoNewPrivileges=yes`、`PrivateTmp=yes`、`ReadWritePaths` 只放行数据目录与接收目录。
**本机没有 Linux 环境，该 unit 从未被 systemd 加载过**；Linux 的采集/注入后端也未经真机验证，
启动后采集与注入会返回 ER-5002 / ER-8001（见 known-gaps 第 2 节）。

### 12.3 launchd LaunchAgent（模板已提供，未 bootstrap）

`deploy/launchd/com.easyremote.hostd.plist`（占位符 `__BINDIR__` / `__CONFIGDIR__` 由
install.sh 渲染）：

```bash
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.easyremote.hostd.plist
launchctl print     gui/$(id -u)/com.easyremote.hostd
launchctl kickstart -k gui/$(id -u)/com.easyremote.hostd
launchctl bootout   gui/$(id -u)/com.easyremote.hostd
```

`plutil -lint` 通过；**没有执行过 `bootstrap`**（本轮不改动用户登录项）。
注意：TCC 权限授予的是"启动它的那个程序"，plist 本身不能预授权。

### 12.4 签名与公证（未执行）

事实：仓库没有 Developer ID Application 证书，也没有 App Store 分发计划；本机从未运行
`codesign` / `notarytool`，`deploy/install.sh` 复制产物时也没有改写签名。
对外分发前必须补做的步骤（**顺序不可颠倒**）：

1. 准备证书：Apple Developer Program → Developer ID Application，导入登录钥匙串：
   `security find-identity -v -p codesigning` 应列出 `Developer ID Application: <TEAM>`。
2. 签名每个二进制（`er-hostd` / `er-control` / `er-cli` / `er-server`），hardened runtime + 时间戳：
   ```bash
   codesign --force --options runtime --timestamp      --sign "Developer ID Application: <TEAM> (<TEAMID>)"      target/release/er-hostd
   codesign --verify --strict --verbose=2 target/release/er-hostd
   ```
3. 打包成 `.pkg`（或 dmg）后对**外层**签名：
   `productsign --sign "Developer ID Installer: <TEAM>" in.pkg out.pkg`。
4. 公证：`xcrun notarytool submit out.pkg --apple-id <id> --team-id <TEAMID> --password <app-specific>`，
   等待 `status: Accepted`。
5. 装订票据：`xcrun stapler staple out.pkg`，再用 `spctl -a -vvv -t install out.pkg` 复核。
6. 权限说明：屏幕录制与辅助功能是 **TCC**，不是 entitlement；沙箱分发才需要
   `com.apple.security.device.camera` 等 entitlement，本项目当前非沙箱，因此只依赖 TCC + 用户授权。
7. 未签名产物的后果：从网络下载会被 Gatekeeper 隔离（`com.apple.quarantine`），
   首次运行必须由用户在"系统设置 → 隐私与安全性"里手动放行；本仓库安装脚本只做本机复制，
   不涉及下载，因此不会附加隔离属性。

**结论：签名与公证状态 = 未完成。任何文档、release note 或安装包都不得声称已签名。**

### 12.5 端口与权限

| 端口 | 协议 | 用途 | 默认 | 暴露建议 |
|---|---|---|---|---|
| 8787 | TCP | 控制面 REST + WebSocket（`/api/v1/*`、`/api/v1/ws`） | `127.0.0.1:8787`（`bind`） | 只经 TLS 反代对公网开放 |
| 3479 | UDP | 中继（opaque relay，按 allocation tag 转发密文） | `0.0.0.0:3479`（`relay_bind`） | 必须公网可达；不能走 HTTP 反代 |
| 随机高位 | UDP | 节点媒体通道（Noise 握手 + 音视频 + 可靠控制流） | 每次会话 `bind_addr:0` | 出站 UDP 必须放行 |

macOS 权限（每台当主机的机器）：

1. 系统设置 → 隐私与安全性 → **屏幕录制**：勾选启动 `er-hostd` 的程序（终端 / launchd 宿主）；
2. 系统设置 → 隐私与安全性 → **辅助功能**：同上，用于注入键鼠事件；
3. **改完必须重启该程序**：TCC 不回溯生效；
4. 自检：`er-cli doctor --json`，看 `screen_recording` / `accessibility` 两项。

Linux（当主机，尚未验证）：X11 需要 `x11grab`；输入注入需要 `/dev/uinput` 权限
（`video` 组或 udev 规则）；Wayland 的采集/注入当前没有实现路径。

---

## 13. 本机自检、双机演练与验收报告

### 13.1 `er-cli doctor`

逐项检查本机能否真正当主机，每项给出 `ok` / `warn` / `error` 与依据：

| 检查项 | 依据 | 判定 |
|---|---|---|
| `screen_recording` | `CGPreflightScreenCaptureAccess()`（macOS 真实 TCC 预检） | 未授权 = error（采集会失败） |
| `accessibility` | `CGPreflightPostEventAccess()` | 未授权 = error（注入 ER-8001） |
| `ffmpeg` | `ProbeReport::detect()` 真实执行 `ffmpeg -version/-encoders/-decoders` | 缺失 = error |
| `h264_encoder` | 从真实编码器表里挑 `h264_videotoolbox` → `libx264`，并列出全部硬件编码器 | 无 H.264 = error |
| `capture_devices` | `ffmpeg -f avfoundation -list_devices` 的真实输出 | 无屏幕设备 = warn |
| `stun` | 新建 UDP 套接字发真实 RFC 5389 binding request，打印映射地址/RTT/可打洞判断 | 拿不到映射 = warn |
| `control_plane` | 真实 `GET /api/v1/healthz` 与 `/version` | 不可达 = error；`database != ok` = warn |
| `relay_udp` | 向 `--relay` 发真实数据报（tag=0、slot=HOST），有界等待回包 | ICMP refused = error；超时 = warn（中继对未知 tag 静默丢弃） |

用法与退出码：

```bash
cargo run -p er-cli -- doctor                         # 文本
cargo run -p er-cli -- doctor --json                  # 机器可读
cargo run -p er-cli -- doctor --server http://127.0.0.1:8787   --relay 127.0.0.1:3479 --stun stun.l.google.com:19302 --bind 127.0.0.1 --timeout-ms 2000
# 退出码：0 = 无 error（warn 允许）；1 = 至少一项 error
```

本机实测（2026-11-28，macOS 14 / M 系列，控制面用
`deploy/server.example.json` 现场启动，`cargo run -p er-cli -- doctor --relay 127.0.0.1:3479`，退出码 0）：

```text
EasyRemote doctor (0.1.0 macos-aarch64)
  [ok   ] screen_recording  屏幕录制权限已授予，可执行真实采集
          - CGPreflightScreenCaptureAccess() = true
  [ok   ] accessibility     辅助功能权限已授予，可注入真实键鼠事件
          - CGPreflightPostEventAccess() = true
  [ok   ] ffmpeg            ffmpeg 可用：ffmpeg version 9.0.2 ...
          - path = /opt/homebrew/bin/ffmpeg
          - encoders = 190, decoders = 527
  [ok   ] h264_encoder      H.264 编码器可用：h264_videotoolbox（硬件）
          - 硬件编码器: h264_videotoolbox, hevc_videotoolbox, prores_videotoolbox
  [ok   ] capture_devices   ffmpeg 可枚举 1 个屏幕采集设备
          - screen[0] Capture screen 0 (input_format=avfoundation)
  [ok   ] stun              STUN 可达，公网映射 103.151.172.151:22002
          - rtt = 67.6 ms；punchable = true（映射地址不同于本地地址）
  [ok   ] control_plane     控制面健康，数据库可用
          - GET http://127.0.0.1:8787/api/v1/healthz -> status=ok database=ok
          - GET /api/v1/version -> latest=0.1.0 min_supported=0.1.0 protocol=1
  [warn ] relay_udp         已发探针，1501 ms 内无回包
          - endpoint = 127.0.0.1:3479；probe = 28 字节（tag=0 slot=HOST）
          - 无回包是预期行为：中继收到未知 tag 时静默丢弃，不回显
summary: 7 ok, 1 warn, 0 error (overall warn)
```

同一次演练脚本内部又跑了一遍（`--json`，控制面换成 drill 自己起的那套）：
`7 ok, 1 warn, 0 error`、退出码 0，其中 `relay_udp` 的 warn 同样来自"中继不回应未知 tag"。

`relay_udp` 的 warn 是**设计预期**：中继只在同一 allocation 的两个 slot 之间转发，
收到未知 tag 时静默丢弃，不回显。因此 doctor 把"无回包"判为 warn，"ICMP port unreachable"
（端口真的没开）才判 error。要证明中继真的能转发，需要一次真实 allocation（见 13.2）。

单独运行、控制面未启动时的实测（同一台机器）：

```text
control_plane  error  无法访问 http://127.0.0.1:8787/api/v1/healthz（ER-3001: cannot reach the control plane）
summary: 6 ok, 1 warn, 1 error (overall error)，exit=1
```

### 13.2 `scripts/drill_two_hosts.sh`（本机实测通过）

```bash
./scripts/drill_two_hosts.sh            # 默认要求 >= 10 帧
./scripts/drill_two_hosts.sh --frames 20
```

脚本做这些事（全部真实组件，无 mock）：

1. `cargo build -p er-server -p er-hostd -p er-control -p er-cli`（debug；本机禁止 release 构建）；
2. 选两个**不同的本机地址**：主机优先 `127.0.0.2`，控制器 `127.0.0.1`；
   macOS 默认没有 lo0 别名，普通用户 `bind(127.0.0.2)` 会得到 `EADDRNOTAVAIL`，
   脚本会尝试 `sudo -n ifconfig lo0 alias`，失败则退回主接口地址（192.168.x.x），
   **并把原因原文写进报告**；
3. 用 `openssl rand` 生成 jwt/ticket 密钥，随机 TCP/UDP 端口启动真实 `er-server`；
   等待 `/api/v1/healthz` 为 ok；
4. 注册一次性账号（curl），分别写两份配置：`bind_addr` 不同、`data_dir` 完全独立；
5. 启动 `er-hostd`（`capture_source: platform`），等 `signalling connected`；
6. 用这套控制面跑一次 `er-cli doctor --json`（顺带验证 doctor 在真实控制面上为绿）；
7. 用 `er-control connect --device drill-host --clipboard ... --type ... --send-file ...` 跑通会话；
8. 解析主机打印的报告 JSON 与控制器日志，断言后打印摘要。

本机实测摘要（2026-11-28，提交 `9f91cfd` 之后；下面是某一次运行的原样输出，
重复运行会因计时/采集抖动有小幅变化——帧数下限、sha256 一致、RESULT PASS 是断言，不会变）：

```text
EasyRemote two-host drill
  addresses          host=192.168.1.192 controller=127.0.0.1
                     127.0.0.2 is not bindable here (sudo: a password is required); using the primary interface address instead
  control plane      http://127.0.0.1:65077 (healthz ok)
  relay              127.0.0.1:54997/udp (real er-server relay)
  data dirs          target/drill/latest/host/data, target/drill/latest/control/data (no shared state)
  path type          direct P2P
  frames decoded     10 (expected >= 10)
  host frames sent   160
  rtt                rtt=16.12ms
  capture source     platform
  file               file: verified 262144 bytes
                     sha256 sent=b879c9bf4eb069b897725c7f2380d93926e351b494cacec515f9792ef32be6e0
                     sha256 recv=b879c9bf4eb069b897725c7f2380d93926e351b494cacec515f9792ef32be6e0
  clipboard          updates=1 applied=0
                     (local write disabled: clipboard_allow_remote_write=false)
  session closed by  controller-finished
  doctor             exit=0, 7 ok, 1 warn, 0 error
  RESULT             PASS
```

产物：`target/drill/latest/`（`server.log` / `hostd.log` / `control.log` / `doctor.json` /
`host_report.json` / `summary.txt` / `drill.json`）。其中 `drill.json` 是给
`er-cli acceptance-report --drill-dir <dir>` 读的机器可读摘要（字段见 13.3），
只是把日志里已经提取到的事实写成 JSON，不引入任何新数字。
断言失败时脚本退出码 1 并打印 `FAIL:` 行；环境不满足（二进制缺失、控制面起不来）退出码 2。

边界（必须和 13.1 一起读）：

* 这是**一台机器上的两个进程**：地址不同、数据目录不同，但共享内核与同一个网络栈；
  它不能替代"两台物理设备 + 跨 NAT"的验收（known-gaps G10/G11）；
* 屏幕权限缺失时主机自动降级为 synthetic，报告里 `capture_source=synthetic` 且
  `capture_fallback` 写明 ER 码与原因；脚本把该行原样打印，不会把降级当成真实采集；
* 剪贴板只验证"控制器的文本到达主机"（`clipboard_updates=1`），
  因为 `clipboard_allow_remote_write=false` 时主机不会改写本机剪贴板（脚本刻意不污染用户剪贴板）。

### 13.3 一键本机验收与验收报告（本机实测 PASS）

```bash
./scripts/acceptance.sh                 # doctor -> selftest -> drill -> 报告
./scripts/acceptance.sh --frames 30     # 提高演练的解码帧数下限
```

脚本按顺序做五件事，任何一步都不 mock：

1. ```cargo build -q -p er-server -p er-hostd -p er-control -p er-cli```（debug）；
2. 用随机 TCP/UDP 端口与 ```openssl rand``` 生成的两把密钥启动真实 er-server，等 ```/api/v1/healthz``` 为 ok；
3. ```er-cli doctor --json --server <URL> --relay <HOST:PORT>```，产物进 ```target/acceptance/doctor.json```；
4. ```er-cli selftest --json```（回环会话），产物进 ```target/acceptance/selftest.json```；
5. ```scripts/drill_two_hosts.sh```（两个独立 data dir + 真实 hostd/control），产物进 ```target/drill/latest/```；
6. ```er-cli acceptance-report``` 把上面三份产物折叠成报告。

```bash
# 单独跑报告生成器（可复用任意一次运行的产物）
er-cli acceptance-report \
  --doctor-json target/acceptance/doctor.json \
  --selftest-json target/acceptance/selftest.json \
  --drill-dir target/drill/latest \
  --md docs/operations/acceptance-report.md \
  --json-out target/acceptance/acceptance.json

# 不提供产物时：对应项标 SKIPPED 并写原因，绝不当作通过
er-cli acceptance-report --no-doctor --no-selftest --json
```

参数：

| 参数 | 作用 |
| --- | --- |
| ```--md PATH``` | 写 Markdown 报告（父目录自动创建；acceptance.sh 覆盖写 docs/operations/acceptance-report.md） |
| ```--json-out PATH``` | 写 JSON 报告（schema = "easyremote.acceptance-report"，schema_version = 1） |
| ```--drill-dir DIR``` | 读 DIR/drill.json；缺文件或解析失败 = 该节 SKIPPED 并写明路径与原因 |
| ```--doctor-json PATH``` / ```--selftest-json PATH``` | 复用已有产物，不重新探测 |
| ```--no-doctor``` / ```--no-selftest``` | 显式跳过（与上面的复用参数互斥） |
| ```--json``` | 只打印 JSON |
| ```--server``` / ```--stun``` / ```--relay``` / ```--timeout-ms``` | 没有 ```--doctor-json``` 时转发给 doctor |

退出码：0 通过、1 有项失败、2 有项被跳过（跳过不是通过）。```scripts/acceptance.sh``` 直接
采用该退出码。

报告包含：本机环境（主机名/系统/CPU/工具链/仓库/提交/分支/工作区是否干净/时间戳）、doctor
逐项结果与证据、selftest 指标、双机演练关键指标（拓扑、路径类型、解码帧数、主机发出帧、
RTT、采集源、文件大小与收发 sha256、剪贴板 updates/applied、会话结束原因），以及
"跨网（两物理设备）"一行——这一行**恒为 SKIPPED**，因为一台机器不可能产出跨网结论。
两机操作与判定标准见 [跨网验收手册](cross-network-acceptance.md)。

```drill.json``` 的字段（全部来自本次运行的日志，不新造数字）：

```json
{
  "schema": 1,
  "kind": "easyremote.drill",
  "topology": "single-machine-two-process",
  "host_address": "192.168.1.192",
  "controller_address": "127.0.0.1",
  "control_plane": "http://127.0.0.1:53538",
  "relay": "127.0.0.1:58866/udp",
  "path_kind": "direct P2P",
  "frames_decoded": 10,
  "expected_frames": 10,
  "host_frames_sent": 159,
  "rtt_ms": 14.02,
  "capture_source": "platform",
  "capture_fallback": null,
  "file_bytes": 262144,
  "file_sha256_sent": "12485e24...",
  "file_sha256_received": "12485e24...",
  "file_verified": true,
  "clipboard_updates": 1,
  "clipboard_applied": 0,
  "clipboard_text_bytes": 26,
  "session_closed_by": "controller-finished",
  "result": "PASS"
}
```

## 12. EasyTier sidecar（可选组网后端）

EasyRemote 可以不依赖任何公网服务器就把两台不同 NAT 后的机器连起来：
daemon 启动时拉起捆绑的 `easytier-core`，用户不需要知道它的存在。

```bash
# 打包一次（下载对应平台发行版，或复用本机已安装的 core）
./scripts/fetch_easytier.sh            # 产出 bundle/sidecar/easytier-core

# 在主机配置里启用
# { "sidecar_enabled": true,
#   "sidecar": { "network_secret": "<至少 8 位>", "reuse_existing": true } }
```

行为约定：

| 情况 | 行为 |
|---|---|
| 机器上已有 EasyTier 网络（例如用户装了 GUI） | **复用**它的地址，不再启动第二个进程 |
| 没有现成网络 | 启动捆绑的 core，默认监听 11020（避开 GUI 的 11010） |
| core 启动失败（端口占用/无权限/二进制缺失） | 记录原因并继续运行，直连与中继路径不受影响 |
| 子进程提前退出 | 错误里带上它的 stderr 末尾几行，例如 `failed to listen on tcp://0.0.0.0:11010` |

macOS 上创建虚拟网卡可能需要管理员权限；非 root 启动时若失败，日志会给出
EasyTier 自己的错误信息，按提示处理即可。中继与直连不依赖 sidecar。

