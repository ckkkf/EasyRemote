# 部署与运维手册（官方云）

> 面向"我方运维这套官方云"的人。**用户自建服务端的章节已作废**（拍板 D1：只做官方单云）。
> 需求：[requirements.md](../product/requirements.md)；架构：[overview.md](../architecture/overview.md)；
> 决策：[ADR-0008](../architecture/decisions/0008-single-cloud-saas.md)。
>
> 核实基准：2026-11-29。仓库里**有** Dockerfile / docker-compose.yml / systemd / launchd 模板，
> 但**没有任何签名、公证或生产验证**。下面把"已有"和"未做"分开写。

## 1. 服务器拓扑

```
                      ┌──────────── 负载均衡 / TLS 终止 ────────────┐
                      │                                            │
        ┌─────────────▼─────────────┐            ┌─────────────────▼──────────────┐
        │ 接入层 er-server（无状态） │            │ 运营后台 /admin（独立鉴权域）    │
        │ auth·captcha·devices      │            │ 用户·设备·会话·封禁·审计·版本    │
        │ sessions·bootstrap·ws     │            └────────────────────────────────┘
        └─────────────┬─────────────┘
                      │
        ┌─────────────▼─────────────┐   ┌──────────────────────────────────────┐
        │ PostgreSQL：账号/设备/会话 │   │ EasyTier relay / rendezvous 节点集群  │
        │            审计（持久化）   │   │ 按地域部署，转发加密隧道流量           │
        │ Redis：presence·扇出·限流  │   └──────────────────────────────────────┘
        │        验证码·PIN·分布式锁 │
        └───────────────────────────┘
```

**服务端不转发画面/音频明文**，也不做转码；带宽成本只来自 EasyTier relay。

> **媒体桥粘性（ADR-0013）**：`/api/v1/sessions/:id/media` 必须按 URL 里的 `session_id`
> 粘到同一副本（一致性哈希或路径级会话保持）。做不到时，把这条路由单独指向一个
> media-bridge 服务组，控制面仍可多副本。没有粘性的部署视为配置错误。

## 2. 本地开发启动

控制面依赖 **Postgres 16 + Redis 7**。本地用 dev compose 起依赖（端口避开常见的 5432/6379）：

```bash
docker compose -f deploy/docker-compose.dev.yml up -d
export ER_SERVER_DATABASE_URL=postgres://easyremote:easyremote@127.0.0.1:55432/easyremote
export ER_SERVER_REDIS_URL=redis://127.0.0.1:56379
# 迁移由服务端启动时自动执行（sqlx migrate），手动执行等价于：
for f in migrations/*.up.sql; do psql "$ER_SERVER_DATABASE_URL" -v ON_ERROR_STOP=1 -f "$f"; done
```


```bash
cargo run -p er-server -- --config deploy/server.example.json
curl -s localhost:8787/api/v1/healthz
cd apps/web && npm ci && npm run dev      # 管理台，与 API 同源
```

> **示例是子集，不是全集**：`deploy/server.example.json` 只列了常用的十几个键，
> 其余字段（`require_signature`、`tls_pins`、`captcha_*`、`login_rate_*`、`cors_origins`…）
> 走 `ServerConfig::default()`。要看全部字段：`grep 'pub ' crates/er-server/src/config.rs`。
>
> 示例本身有两条用例守着：**键名必须都是真实字段**（serde 会静默忽略拼错的键），
> 且**示例必须能通过 `validate()`**——照抄起步不该第一步就撞配置错误。

配置字段见 [server-architecture.md](../architecture/server-architecture.md) 第 3 节。
注意：`access_token_ttl` / `refresh_token_ttl` / `pairing_ttl` / `relay_allocation_ttl` /
`relay_max_kbps` / `heartbeat_ms` 目前只能写在文件里，没有环境变量入口。

## 3. 容器化

`deploy/Dockerfile` 与 `deploy/docker-compose.yml` 存在，**未在生产验证**。
容器化时必须注意两点：

1. 多副本要求 Postgres + Redis 同时就绪（[ADR-0011](../architecture/decisions/0011-data-layer-multi-instance.md)）：数据库已迁 Postgres，Redis 仍在 P1 待办；
2. 服务端要能访问 EasyTier relay 的 UDP 端口，不要把 relay 塞进同一个 Pod 抢端口。

## 4. EasyTier relay / rendezvous 部署

**现状：未部署**（known-gaps G16）。目标形态：

- 至少两个地域各一组 relay，客户端由 `/client/bootstrap` 拿到就近 peers；
- relay 只转发加密隧道流量，不持有账号网络密钥；
- 容量按"同时中继会话数 × 平均码率"估算，1080p60 约 8–15 Mbps/会话；
- 监控：relay 的并发会话数、转发字节、丢包。

## 5. 备份与恢复

| 项 | 现状 | 目标 |
|---|---|---|
| 数据库 | Postgres（`database_url`），备份脚本待补 | 每日全量 + WAL 归档（PITR） |
| 审计日志 | 与业务同库 | 独立保留期（建议 ≥180 天） |
| 恢复演练 | 未做 | 每季度一次，记录 RTO/RPO |

## 6. 监控指标

必须暴露：`/healthz`（含数据库状态）、登录失败率、验证码失败率、会话建立 P99、
在线设备数、relay 并发与会话数、WS 连接数、错误码分布；
外加基础设施指标：Postgres 连接池占用/慢查询/复制延迟、Redis 内存/命中率/连接数。
> **中继（P5-T7）**：自研 UDP 中继 `relay_enabled` **默认关闭**，启动若开启会打 WARN。
> 生产环境的中继由 EasyTier relay 承担（见 `third_party/VERSIONS.md`）。

**现状**：`/metrics` 已上线（Prometheus 文本格式）：uptime、WS 连接数、DB 池占用、Redis 可用性、活跃会话数、HTTP 状态分布、错误码分布；多副本逐副本抓取后聚合。

## 7. 升级与回滚

- 服务端：滚动升级，接入层无状态；数据库迁移必须可回滚（迁移脚本与回滚脚本成对提交）。
- 客户端：`/client/bootstrap` 下发 `min_version`，低于则强制升级；灰度按设备百分比放量。
- 回滚：保留上一版本镜像 + 数据库迁移的 down 脚本。

## 8. 故障排查

| 现象 | 先查什么 |
|---|---|
| 客户端登录 401 | 验证码是否过期（120s）、账号是否被封禁、`/auth/login` 的限流计数 |
| 客户端报"无法连接服务器" | DNS / TLS / 接入点是否在 bootstrap 列表里；不要在客户端写死 IP |
| 设备显示离线但机器开着 | WS 是否连着；EasyTier 实例是否起来；虚拟 IP 是否分配 |
| 能连上但黑屏 | Sunshine 是否在跑、屏幕录制权限、编码器初始化日志；配对是否完成 |
| 画面卡顿 | 是否走了 relay；relay 带宽是否打满；码率档位是否超权益 |
| 免密连接被拒 | 被控端 `unattended` 是否开、账号是否一致、服务端是否一键全关 |

## 9. 客户端分发与签名

**现状：未做。** 需要：Windows 代码签名证书、macOS Developer ID + 公证、Android 签名密钥、
自动更新清单托管。没有签名会导致用户每次安装都要手工绕过系统拦截。

## 10. 上线检查清单

- [ ] 接入层至少两副本 + 健康检查
- [ ] 数据库备份与恢复演练通过
- [ ] relay 至少两个地域，实测对称 NAT 下可连
- [ ] 强制升级通道可用（`min_version` 生效）
- [ ] 审计可查：谁、何时、以何种方式连了哪台设备
- [ ] 产物中不含上游官方二进制（EasyTier / Sunshine / Moonlight）
- [ ] 客户端三平台签名完成
- [ ] 上游分发义务已确认（G21，拍板暂缓，发布前必须补）

## 11. 已知不一致

- 服务端仍是 SQLite 单副本；多副本需要先换 Postgres + Redis（见第 1 节与 ADR-0011）。
- `/version` 的三个版本字段目前都等于构建版本，没有真实的最低支持版本逻辑。
- `deploy/install.sh` 已删除（面向用户自建，与单云形态不符）；systemd/launchd 模板保留给过渡期的 `er-hostd`。

## 备份与恢复（P10-T9）

| 脚本 | 作用 | 什么时候跑 |
|---|---|---|
| `deploy/server/backup.sh` | Postgres 全量 + Redis 关键键（`er:data:*`、`er:config:*`），并做可读性校验 | 每日定时 + 发版前 |
| `deploy/server/restore.sh` | 恢复备份，**必须 `CONFIRM=yes`**，恢复后打印关键表行数 | 演练 / 真事故 |

**为什么 Redis 只备份两类键**：presence、ratelimit、captcha 都是可重建的临时状态，备份它们只会让恢复变慢、还可能把过期的限流计数带回来。数据通道密钥与会话绑定，丢了等于会话中断——所以要备。

**恢复演练（每季度一次，必须真跑）**：

```bash
# 1) 造一份备份
DATABASE_URL=... REDIS_URL=... BACKUP_DIR=/tmp/bk ./deploy/server/backup.sh
# 2) 在一个空库里恢复（不要在生产库演练）
CONFIRM=yes DATABASE_URL=postgres://.../er_drill ./deploy/server/restore.sh /tmp/bk/pg-*.dump
# 3) 核对行数与审计时间范围
psql .../er_drill -c "SELECT min(at), max(at), count(*) FROM audit_log;"
```

**多副本注意**：备份只需要在一个副本上跑（数据在 Postgres/Redis 里，不在副本本地）。定时任务用 Redis 锁选主，别让每个副本各跑一遍（R9）。

## 灰度发布顺序（P10-T5/T6）

1. `POST /admin/releases` 写入产物（url + sha256 + Ed25519 签名）；
2. `POST /admin/version` 把 `rollout_percent` 从 5 → 25 → 100，`min_supported_version` 先不动；
3. 观察 24 小时：崩溃率、首帧耗时、`er_sessions_path_total` 的 relay 占比；
4. 确认无回退后，再把 `min_supported_version` 抬到新版本——这一步才是强制更新。

## 压测与长跑（`scripts/soak.sh`）

服务端上线前必须跑一次长跑。脚本把「起服务 → 压测 → 采样 RSS」串成一条命令，
采样写文件，**不依赖终端是否还开着**：

```bash
# 1000 连接跑 12 分钟（hold 360s + soak 360s），后台跑
./scripts/soak.sh 1000 360 --background

# 随时看内存曲线
./scripts/soak.sh --report

# 8 小时长跑（需求 §9）
./scripts/soak.sh 1000 14400 --background
```

产物：

| 文件 | 内容 |
|---|---|
| `/tmp/er-soak-rss.csv` | 每 15 秒一行：`elapsed_s,rss_mb` |
| `/tmp/er-soak-load.log` | 压测工具输出（含 JSON 汇总：建连数、握手延迟分位、探活） |
| `/tmp/er-soak-server.log` | 服务端日志（`log_level=warn`） |

**跑测试与读曲线时注意六件事**：

1. **依赖没起来会被误判成代码坏了**。Postgres 容器崩过一次（`Exited (255)`，
   日志写「not properly shut down」），结果 13 个用例报 `cannot open database`。
   `scripts/verify-all.sh` 现在跑测试前先调 `scripts/check-test-deps.sh`，
   探不到端口就直接说「**这不是代码问题**」并给修复命令。
2. **集成测试会给每个用例建一个 schema**（`t_<随机>`），跑几十轮就堆到几千个，
   之后迁移开始失败、一堆用例同时红——**看起来像 flaky，其实是环境脏了**。
   同一条流水线上还会调 `scripts/guard-test-schemas.sh`，超过 1500 个就自动清；
   手工清用 `scripts/clean-test-schemas.sh`。
3. **RSS 平坦 ≠ 无泄漏**。macOS 会把空闲页压缩，压缩页不计入 RSS；
   1000 条 WebSocket 只占个位数 MB 就是证据。要证明无泄漏得用堆剖析。
4. **单次压测的尾延迟不能当基准**。同一规模两轮，P95 可能是 5 ms 也可能是 42 ms
   （见 `docs/reports/loadtest.md` §10.5）。要下结论请多跑几轮取中位数。
5. **压测会往库里写数据**（每个连接一台设备）。跑完记得清理，或用独立库。
6. **后台跑必须脱离进程组**。`--background` 用的是 `start_new_session`（等价 setsid），
   因为 `nohup` 只挡 SIGHUP：调用方（终端/CI/自动化）超时被杀时整组收到 SIGTERM，
   压测会在没有任何日志的情况下消失。第一次跑 8 小时就是这么死的（采样停在 2100 秒）。
