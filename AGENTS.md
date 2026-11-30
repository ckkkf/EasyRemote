# AGENTS.md — EasyRemote 开发规范

> 本文件是**编码与评审的唯一标准**。任何人（含 AI）在本仓库写代码前必须先读完。
> 需求看 [docs/product/requirements.md](docs/product/requirements.md)，
> 选型看 [docs/architecture/tech-stack.md](docs/architecture/tech-stack.md)，
> 缺口看 [docs/architecture/known-gaps.md](docs/architecture/known-gaps.md)。
> 本文件与它们冲突时，以需求与 ADR 为准，并回来改本文件。
>
> 规则编号固定（R1–R10），评审时直接引用编号，例如"违反 R4.2"。

---

## R1 代码要整齐简洁，禁止过度冗余

**判断标准**：同样的意图只写一次；读者能在 10 秒内看懂这段在做什么。

| 禁止 | 改法 |
|---|---|
| 复制粘贴的 handler / DTO 转换 / 错误映射 | 抽成函数或泛型；三处相似就抽 |
| 同一文件里两种风格的错误处理 | 统一 `Result<T, EasyRemoteError>` + `?` |
| 为一行逻辑包一层函数、为一个字段建一个结构体 | 直接写；抽象要有第二个使用者 |
| 注释复述代码 | 删掉，改注释"为什么" |
| 保留注释掉的旧代码 | 删掉，git 里有 |
| 未使用的参数、字段、`#[allow(dead_code)]` | 删掉或说明原因 |

**冗余的典型信号**：一个函数里出现 3 段几乎一样的 `if`；一个模块里 5 个 `map_err` 都在做同一件事；两个 DTO 字段完全一样只是名字不同。

---

## R2 遵循开闭原则，代码要可扩展，适当使用设计模式

**核心要求**：新增一种"种类"时，**不修改核心流程**，只新增一个实现。

| 场景 | 扩展点 | 反面做法 |
|---|---|---|
| 新增平台后端（输入注入、采集、剪贴板） | 实现既有 trait（如 `PlatformPoster`） | 在调用处加 `if cfg!(target_os)` |
| 新增连接策略 | `enum ConnectionPolicy` + `match` 单点分发 | 在三个 handler 里各写一遍判断 |
| 新增错误码 | 往 `ErrorCode` 注册表加一条 | 自定义字符串错误 |
| 新增配置项 | 加到 `ServerConfig` / `NodeConfig` 并补校验 | 读环境变量散落各处 |
| 新增存储实现 | 抽 trait（如 `SessionStore`） | 直接在 handler 里写 SQL |

**适当使用**，不要为了模式而模式：

- 用得上：策略（连接方式）、工厂（编码器选择）、观察者（事件扇出）、仓储（数据访问）、状态机（会话生命周期）。
- 用不上：为一个实现建接口、为两个字段建 Builder、单例满天飞。

**判断方法**：如果你预见到"半年内会加第二种"，就抽扩展点；否则直接写，等第二次出现再抽。

---

## R3 禁止超长方法与超长文件

**硬指标**（超出即评审不通过）：

| 项 | 硬上限 | 建议值 |
|---|---|---|
| 单个函数 | 80 行 | ≤ 50 行 |
| 单个文件 | 800 行 | ≤ 600 行 |
| 嵌套层级 | 4 层 | ≤ 3 层 |
| 函数参数 | 5 个 | 超过用配置结构体 |
| 单个 `match` 分支体 | 30 行 | 抽成函数 |

**拆分手法**：按"阶段"拆（校验 → 取数 → 变换 → 落库 → 响应）；按"变化原因"拆（R2）；把纯计算从 IO 里剥出来（顺便可测）。

**存量超标文件**（碰它就必须顺手拆，不允许继续加长；2026-11-30 重新核对）：

| 文件 | 行数 | 备注 |
|---|---|---|
| `er-clipboard/src/engine.rs` | 1119 | 剪贴板同步引擎（legacy 承载） |
| `er-daemon/src/web_host.rs` | 966 | legacy 运行时 |

**存量超标函数**（2026-11-30 用 `clippy.toml` 的 `too-many-lines-threshold = 80` 实测；
跑 `cargo clippy -W clippy::too_many_lines` 就能复现）：

| 函数 | 行数 |
|---|---|

**14 个产品 crate 已全部清零**（2026-11-30）：没有任何函数超过 80 行。
legacy crate（`er-agent` / `er-net` / `er-media` / `er-daemon` / `er-clipboard`）仍有超长函数，随 P12 退役处理。

已拆掉的文件（不再计入）：`er-control/src/main.rs`（**858 → 227 + `connect.rs` 419 + `tests.rs` 221**，
按「命令行解析」与「连接流程」分开）。

**产品 crate 已没有超过 800 行的文件**（2026-11-30）；剩两个都在 legacy：`er-clipboard/src/engine.rs` 1119、`er-daemon/src/web_host.rs` 966。

已拆掉的文件（更早）：`er-hostd/src/main.rs`（**934 → 323 + `session.rs` 257 + `web.rs` 183 + `tests.rs` 196**，
按「命令行/启动」与「会话执行」「浏览器媒体桥」「测试」分开）、`er-cli/src/doctor.rs`（**1099 → 307 + `doctor/checks.rs` 227 + `doctor/network.rs` 353 + `doctor/tests.rs` 234**，
按「报告结构/参数」与「平台检查」「网络探针」「测试」分开）、`er-files/src/receiver.rs`（**1049 → 383 + `receiver/flow.rs` 798**，
按「类型/构造/运行」与「一次传输的流程」分开；子模块能看父模块私有字段，所以不用改可见性，只把跨模块调用的 `handle_offer` 标了 `pub(super)`）。

已拆掉的（不再计入）：`er-server/src/db.rs`（→ 11 个文件，最大 219 行）、`er-daemon/src/duplex.rs`（→ 4 个文件）、
`er-data/src/files.rs`（→ 334 行 + `files/tests.rs` 515 行）、
`er-server/src/service.rs`（1213 → 根 350 行 + `session.rs` 644 + `candidates.rs` 136 + `tests.rs` 126）、
`er-control-client/src/control.rs`（977 → REST 530 + `control/signal.rs` 466）、
`er-server/src/service/session.rs::create_session`（119 → 拆成 `validate_target` / `decide_auto_approve` / `build_record`，主函数 45 行）、
`er-input/src/mapping.rs` 的 `macos_keycode` / `linux_keycode`（114 / 108 → 按 HID usage 区段分派到 `*_alnum` / `*_editing_and_punctuation` / `*_function_keys` / `*_navigation` / `*_keypad` / `*_modifiers`；**改表前先加钉住用例**）、
`er-input/src/injector.rs::inject`（108 → 抽出 `inject_key`）、
`er-sunshine/src/process.rs::start`（85 → 抽出 `spawn_child` / `feed_pin` / `take_output`）、
`er-pairing/src/protocol.rs::pair`（128 → 抽出 `build_pair_client` / `pair_step`（**五步共用一个骨架**）/ `build_server_challenge_response` / `verify_host_proof` / `finalise`）、
`er-files/src/receiver.rs::handle_offer`（110 → 抽出 `reject_and_continue`（6 处重复收成 1 个）/ `acquire_permit` / `finish_skipped` / `announce_accept`）、
`er-files/src/sender.rs::run_session`（96 → 抽出 `open_source`：开文件 + 定位续传点 + 分片大小与限速器）、
`er-files/src/receiver.rs::receive_chunks`（154 → 拆成 `next_frame` / `handle_control` / `absorb_chunk` / `handle_out_of_order`，主函数 30 行）、
`er-stream/src/h264.rs::SpsInfo::parse`（108 → 按语义段拆成 `parse_high_profile` / `skip_scaling_lists` / `skip_poc_fields` / `parse_frame_size` + 纯计算 `FrameSize::dimensions`；比特顺序不变，靠 36 条用例兜底）、
`er-control-client/src/control/signal.rs::dial`（89 → 拆成 `build_upgrade_request` / `connect_with_timeout` / `send_hello` / `await_welcome` + 两个错误构造函数）、
`er-server/src/config.rs::validate`（113 → 拆成 `validate_addresses` / `validate_secrets` / `validate_urls` / `validate_durations` / `validate_limits`）、
`er-server/src/routes/mod.rs::app`（98 → 按鉴权级别拆成 `public_routes` / `internal_routes` / `user_routes` / `admin_routes` / `device_and_session_routes` / `session_routes`）、
`er-server/src/routes/auth.rs` 的 `register`（83 → 抽出 `resolve_username`）与 `login`（82 → 抽出 `lookup_by_identifier` / `enforce_login_rate_limit`）、
`er-server/src/media_bridge.rs::serve`（149 → 拆成 `read_and_admit` / `enter_room` / `announce_joined` / `pump`，主函数 20 行）、
`er-server/src/ws.rs::serve`（198 → 拆成 `await_hello` / `resolve_device` / `register_presence` / `announce` / `run_socket_loop` / `teardown`，主函数降到 30 行内）。

---

## R4 站在攻击者角度做防御性编码：必须防横向越权与纵向越权

**把每个接口都当成"已经泄露给攻击者"来设计。**

### R4.1 每个受保护接口的四步校验（顺序固定）

1. **认证**：有没有有效令牌（`auth::authenticate`）；
2. **归属**：这个资源是不是你的（**写进 SQL 条件，不要查出来再比**）；
3. **状态**：当前状态允不允许这个操作（如会话已 ended 不能再 approve）；
4. **幂等**：重复请求会不会造成二次副作用。

### R4.2 横向越权（同角色，跨资源）

```rust
// 反例：只按 id 查，谁拿到 id 都能读别人的设备
let device = db::find_device(conn, device_id).await?;

// 正例：归属写进查询；查不到统一返回 404，不泄露"存在但无权"
let device = db::find_device_owned(conn, device_id, auth.user_id()).await?
    .ok_or_else(|| ApiError::new(ErrorCode::DeviceNotFound, "设备不存在"))?;
```

**要点**：

- 列表接口一律按 `user_id` 过滤，不允许"先全查再内存筛"；
- 子资源（`/sessions/:id/candidates`、`/devices/:id/pin`）必须先校验父资源归属；
- 越权与不存在**返回同一个错误**，避免用错误码探测资源是否存在；
- 设备令牌只能操作自己这台设备，不能借设备令牌读同账号其他设备（除明确设计）。

### R4.3 纵向越权（低权限调高权限）

- 运营接口（`/admin/*`）独立鉴权域，**不复用用户令牌**；
- 权限判定集中在服务端，客户端传来的任何"我是 VIP/我是管理员"一律不信；
- 新增接口时必须显式声明鉴权级别（公开 / 用户 / 设备 / 运营），并在路由表里可见。

### R4.4 其它必须防的

| 风险 | 做法 |
|---|---|
| 枚举 | 设备码、验证码、PIN 全部限流 + 一次性 + 短 TTL |
| 重放 | 请求签名带时间戳 + nonce（Redis 去重） |
| 路径穿越 | 文件相关一律走沙箱校验，不接受客户端拼路径 |
| 注入 | 只用参数化查询，禁止字符串拼 SQL |
| 资源耗尽 | 请求体、分页大小、并发连接都要有上限 |
| 时序泄露 | 账号不存在与口令错误走同一路径（已有实现，别破坏） |

---

## R5 禁止把敏感信息、日志、报错暴露给用户或前端

**四道闸，缺一不可**：

| 闸 | 规则 |
|---|---|
| 响应体 | 只返回 `ErrorBody{code, message, detail?, request_id}`；`message` 是可展示的中文短句 |
| 日志 | 完整错误进日志（`tracing::error!`），但**脱敏**：令牌、验证码、PIN、网络密钥、密码、Cookie 一律不落 |
| 前端/客户端 | 只拿到 `code` + 文案；不拿堆栈、SQL、路径、内部主机名 |
| 审计 | 记录"谁做了什么"，不记录凭据本身 |

```rust
// 反例：把数据库错误原文返回给调用方
Err(anyhow!("query failed"))

// 正例：日志留全量，响应只给码
tracing::error!(error = %e, device_id = %id, "查询设备失败");
Err(ApiError::new(ErrorCode::InternalStorage, "服务暂时不可用"))
```

**额外禁止**：`detail` 字段放原始错误；调试接口在生产开启；把 `.env` / `server.json` 打进客户端。

---

## R6 功能要成体系，遵循项目规则，禁止自成一套

**新功能必须先找"既有的那一套"，接进去，而不是另起炉灶。**

| 维度 | 唯一实现 | 禁止 |
|---|---|---|
| 错误码 | `er-core::ErrorCode` | 自定义字符串错误、自定义 HTTP 状态 |
| 线协议 | `er-proto` | 在 handler 里手搓 JSON 结构 |
| 配置 | `ServerConfig` / `NodeConfig` | 到处 `std::env::var` |
| 日志 | `tracing` + `logging::init` | `println!` / `dbg!` 进主路径 |
| 鉴权 | `auth::authenticate` | 自己解析 `Authorization` |
| 时间 | `util::now_ms` | 各处各写一遍系统时间 |
| ID | `er-core::ids` | 自己拼 UUID 字符串 |
| 数据访问 | `db` 模块的查询函数 | handler 里直接拼 SQL |

**新增模块的自检**：它是否重复了某个已有 crate 的职责？如果是，改成扩展那个 crate，或在 ADR 里说明为什么必须新开。

---

## R7 注释必须写全，且用中文

| 位置 | 要求 |
|---|---|
| 模块头 | 这个模块负责什么、边界在哪、依赖谁、不做什么 |
| 公开函数/类型 | 说明用途、参数含义、错误条件、并发/幂等语义 |
| 复杂分支 | 解释"为什么这么判"，不是"这行在干什么" |
| 常量 | 数值的来源与调参依据（如"RTO 180ms 来自 3 次实测"） |
| TODO/FIXME | 必须带缺口编号（`TODO(G28):`）或 ADR 编号，禁止裸 TODO |

**注释语言**：中文。代码标识符保持英文。

**落地规则（P0-T11）**：新增或修改的公开项必须写中文注释；存量英文注释在「触碰该文件」时顺手改，
不要求一次性翻译。评审按本条判断新增代码，不按历史文件判断。

```rust
/// 校验连接验证码并放行会话。
///
/// 失败五次后会话转 rejected，防止暴力尝试；成功后写入审计。
/// 注意：这里只校验"能不能连"，不校验"能操作什么"——权限位在会话建立后另行下发。
pub async fn verify_session_code(...) -> Result<SessionDto> { ... }
```

---

## R8 禁止循环内操作数据库；禁止无界全量查询

### R8.1 禁止 N+1

```rust
// 反例：100 个设备 100 次往返
for id in ids { let d = find_device(conn, id).await?; out.push(d); }

// 正例：一次 IN 查询
let devices = find_devices_by_ids(conn, &ids).await?;
```

- 需要关联数据时用 `JOIN` 或一次批量查完再在内存里按 key 组装；
- 批量写入用多值 `INSERT` 或 `COPY`，不要循环单条插；
- 事务里循环更是灾难：锁持有时间线性增长。

### R8.2 一切列表接口必须分页

| 规则 | 值 |
|---|---|
| 默认页大小 | 20 |
| 单页上限 | 100（超过直接拒绝，不静默截断） |
| 分页方式 | 优先**游标**（`(created_at, id)` 复合游标）；offset 只允许小表或后台导出 |
| 必须排序 | 无 `ORDER BY` 的分页结果不稳定，视为 bug |
| 响应 | 带 `next_cursor` / `has_more`，不返回总数（大表 `COUNT(*)` 很贵） |

**以下场景现在数据少，但按"以后会大"处理**：审计日志、会话历史、设备列表、文件列表、验证码/登录记录、中继分配记录。

---

## R9 必须面向多实例部署开发

**任何"放在进程内存里"的状态，在多实例下都是 bug。**

| 禁止 | 替代 |
|---|---|
| `static` 变量存业务状态 | Redis |
| `Arc<Mutex<HashMap>>` 做在线表 | Redis Set/Hash + TTL |
| 进程内 channel 跨设备推送 | Redis pub/sub |
| 启动时加载全量数据进内存 | 按需查询 + 缓存 |
| 本地文件存共享状态 | 对象存储 / 数据库 |
| 每个副本各跑一遍定时任务 | Redis 锁选主，只让一个副本执行 |

**Redis 键规范**：`er:<域>:<id>` 形式，例如 `er:presence:device`、`er:captcha:<id>`、`er:ratelimit:login:<ip>`。
所有键必须设 TTL（除明确需要持久化的），并在代码里集中定义键前缀常量，禁止散落字符串。

**幂等**：写接口要能承受"同一请求打到两个副本"（唯一约束 + 幂等键）。

**时间**：跨实例比较时间一律用服务端时间（`util::now_ms`），不信客户端时钟。

---

## R10 SQL 必须优化

| 规则 | 说明 |
|---|---|
| 禁止 `SELECT *` | 只取需要的列；表结构变化时不会静默带出新字段 |
| 索引先行 | 每个 WHERE/ORDER BY/JOIN 的列都要有索引支撑；复合索引注意最左前缀 |
| 禁止在索引列上套函数 | `WHERE date(created_at) = ...` 会全表扫；改成范围查询 |
| 大表分页用游标 | `OFFSET 100000` 越翻越慢 |
| 避免 COUNT 全表 | 需要总数时用估算或缓存 |
| 批量操作走一条语句 | 见 R8.1 |
| 事务要短 | 事务里禁止网络调用、禁止循环 |
| 慢查询必须看执行计划 | 新增复杂查询时，提交前跑一次 EXPLAIN 并贴结论 |
| 连接池有上限 | 总连接数 = 副本数 × 池大小 ≤ PG 最大连接的 80% |

**索引示例**：

```sql
-- 审计按用户 + 时间倒序分页
CREATE INDEX idx_audit_user_time ON audit_log (user_id, created_at DESC);
-- 设备码唯一
CREATE UNIQUE INDEX idx_devices_code ON devices (device_code);
```

---

## 附 A：提交前自检清单

- [ ] 没有复制粘贴的重复逻辑（R1）
- [ ] 新增"种类"时改的是扩展点，不是核心 `if`（R2）
- [ ] 没有函数超过 80 行、文件超过 800 行（R3）
- [ ] 每个受保护接口都做了：认证 → 归属 → 状态 → 幂等（R4）
- [ ] 越权与不存在返回同一个错误（R4.2）
- [ ] 响应里没有堆栈、SQL、路径、内部主机名（R5）
- [ ] 日志里没有令牌、验证码、PIN、密钥（R5）
- [ ] 用的是既有错误码、DTO、配置、鉴权（R6）
- [ ] 公开 API 有中文文档注释，TODO 带编号（R7）
- [ ] 没有循环查库；列表接口都分页且带上限（R8）
- [ ] 没有进程内业务状态；Redis 键有前缀与 TTL（R9）
- [ ] 新查询有索引；复杂查询贴过执行计划（R10）
- [ ] `./scripts/verify-all.sh` 全绿（Rust 的 fmt/clippy/test + Web 的 typecheck/test/build + Flutter 的 **dart format**/analyze/test + legacy 边界 + 产物二进制检查 + 进度表）
- [ ] 如果这次改动影响计划任务，`docs/plan/development-master-plan.md` 的进度表已同步（`python3 scripts/plan_progress.py --check` 退出 0）

## 附 A.1 复盘记录（P12-T7，2026-11-29）

按实践回看 R1–R10，只改一条，其余保持：

| 条目 | 结论 |
|---|---|
| R1–R3 | 保持。函数/文件上限在实施中确实拦下了几个「顺手写长」的函数 |
| R4 | 保持。R4.2 的「越权与不存在同响应」在 admin 域复用时直接生效 |
| R5 | 保持。日志脱敏在故障演练里被验证过（响应体无内部细节） |
| R6 | 保持，但补一句：**新增 crate 前先问「能不能扩展已有 crate」**——本轮 `er-data` 是必要的，而手写文件名校验那次就是违反了它 |
| R7 | 保持 |
| R8 | 保持 |
| R9 | 保持。运行期开关放 Redis 时踩到「全局键导致并行测试互相覆盖」，正好印证本条 |
| R10 | 保持 |
| **附 A** | **新增一条**：改动影响计划时同步进度表（见上） |

## 附 B：一票否决项

出现任一条，代码不合并：

1. 主路径 `unwrap()` / `expect()` / `panic!`（初始化与测试除外，且必须有注释说明为什么安全）；
2. 手写 SQL 字符串拼接用户输入；
3. 接口只按资源 ID 查询、不校验归属；
4. 把底层错误原文返回给调用方；
5. 在响应或日志里出现令牌、验证码、PIN、网络密钥；
6. 无 `LIMIT` 的列表查询；
7. 循环内 await 数据库；
8. 业务状态放进程内存；
9. 新增自定义错误码字符串或自定义响应结构；
10. 注释写"计划中/以后补"而没有对应缺口编号。

## 附 C：语言与格式

| 项 | 规范 |
|---|---|
| Rust 格式 | `cargo fmt`（`max_width = 100`，见 `rustfmt.toml`） |
| Rust 静态检查 | `cargo clippy --workspace -- -D warnings` |
| 命名 | 类型 CamelCase、函数与变量 snake_case、常量 SCREAMING_SNAKE |
| Dart/Flutter（客户端） | `dart format`；UI 层不发请求，统一走 bridge；常量集中在 `lib/constants` |
| SQL | 关键字大写、表名列名 snake_case、迁移文件成对（up/down） |
| 提交信息 | `feat|fix|docs|refactor|test|chore(scope): 中文描述`，一次提交一件事 |

## 附 D：与文档的关系

- 本文件只管"怎么写"，不管"做什么"；需求变更去改 `docs/product/requirements.md` 并加 ADR。
- 发现规范与现有代码冲突：**先按规范写新代码**，旧代码在下次修改时顺手改；不要为了"保持一致"而复制坏味道。
- 规范本身要改，改本文件并在提交信息里说明理由。
