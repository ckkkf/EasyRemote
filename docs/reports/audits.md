# 审计记录：查过什么、结论是什么

> 核实基准：2026-11-30 工作树。
> 这份文件记的是**审计动作与结论**，不是计划进度。目的只有一个：
> **下次不用重查**。负面结论（「查过，没问题」）和正面结论一样值钱。

## 怎么用

- 要动某个面之前先扫一眼这里：也许已经有人查过，并且写清了为什么那样写；
- 新增审计时**同时记下方法与结论**——只写「查过了」等于没查；
- 「结论」列里的 ✅ 表示查过且没问题，⚠️ 表示查到问题并已修，⛔ 表示查到但没修（附缺口编号）。

## 一、安全与权限

| 面 | 方法 | 结论 |
|---|---|---|
| SQL 拼接 | 全仓 grep `format!` 进 SQL | ✅ 0 处（`{DEVICE_COLUMNS}` 是编译期常量） |
| 路径穿越（`er-data` 文件） | 读 `path_for` 与所有调用方 | ⚠️ **无洞但防护是隐式的**：靠「先查 `transfers` 表」做白名单，不是字符串过滤。已在 `path_for` 文档写明安全前提，并用例钉住「id 只含小写字母与数字」 |
| 会话权限（数据面） | 读 `DataToken` 与 `er-data` 全部处理器 | ⚠️ **权限绕过**：令牌不带权限位，剪贴板/文件只受服务端全局开关约束。已把 `SessionPermissions` 放进签名令牌并逐项判定 |
| 越权与不存在同响应 | 读 devices/sessions/pairings 路由 | ✅ 全部用 `find_*_owned`（归属写进 SQL），越权与不存在同一个 404 |
| 鉴权矩阵 | 遍历全部 54 个端点发未认证请求 | ⚠️ 抓到 3 处「先解析请求体再鉴权」并修正；`check-auth-matrix.sh` 守住不再漏 |
| 签名规范串 | 读 `er-proto::update::canonical` | ⚠️ **字段边界可挪**（`("a\|b","c")` 与 `("a","b\|c")` 同串）。改成每段带字节长度前缀 |
| 调试器检测 | 实测 `sysctl(KERN_PROC_PID)` 的字段偏移 | ⚠️ **假阴性**：`p_flag` 被放在 `p_pid` 的偏移上，永远返回「没调试器」。改用显式偏移，并用 lldb 双向验证 |
| 日志脱敏 | 扫响应体 + 数据库/Redis 错误文本 | ✅ 令牌/验证码/PIN/密钥都不落；`redact_url_credentials` 处理连接串 |

## 二、契约一致性（两边各写一遍的东西）

| 面 | 方法 | 结论 |
|---|---|---|
| 错误码 ↔ 客户端文案 | 双向比对 `ER-xxxx` | ⚠️ 47 个码没有文案（含网络与文件传输全部）。补齐后 `check-error-codes.sh` 守住 |
| 代码路由 ↔ 文档路由表 | 抽出 `routes/mod.rs` 全部路径比对 | ⚠️ 24 个端点文档里没有。补成两张表，`check-routes-doc.sh` 守住 |
| 需求 §9「现状」↔ 实测报告 | 逐项核对 | ⚠️ 文档**低报**了现状（有数据也写「未测」）。改成「未测 / 部分 + 数字 + 出处」 |
| 需求 §11 ↔ 验收报告 | 条数、结论、理由 | ✅ 8 对 8；`check-acceptance.sh` 守住「非通过项必须写理由」 |
| `TODO` 编号 ↔ 缺口表 | 抽全部 `TODO(...)` 校验编号存在 | ⚠️ 11 处 `TODO(api)` / `TODO(i18n)` 是**假编号**。映射到真实缺口，补 G33/G34 |
| `--print-config` 模板 ↔ `validate()` | 跑一遍 | ⚠️ 模板缺凭据必然校验失败。改成「只补 email/password 就必须通过」的用例 + 打印提示 |
| `er-control --help` ↔ 实际参数 | 比对 `VALUE_FLAGS` 与 `USAGE` | ⚠️ `stream` 子命令 10 个参数全没写。补上并加用例 |
| `er-cli doctor` 检查项 ↔ 文档 | 双向比对 | ⚠️ 8 项检查没有任何说明。新增 `docs/operations/doctor.md` + 用例 |
| `deploy/server.example.json` ↔ `ServerConfig` | 键集合比对 | ✅ 示例本身合法且能通过校验；加了「键必须是真实字段」的用例防拼写错误 |
| `selftest` 说明 ↔ 实际覆盖 | 读实现 | ⚠️ **半真话**：说「跑一次完整会话」，实际是 legacy 进程内回环，不测控制面/EasyTier/Sunshine。说明里写明不测什么 |

## 二·五、协议字段：服务端发了，客户端读不读

| 面 | 方法 | 结论 |
|---|---|---|
| `detail` 里的 `retry_after=` | 全仓搜解析方 | ⚠️ **没人读**。限流时服务端一直在发「等多久」，客户端从没解析 → 文案永远没有具体秒数。已补 `UserFacingError.retryAfter` |
| 响应 DTO 的 138 个字段 | 在 Flutter/Web/Rust 客户端里找引用 | 10 个没人读。其中 **`DeviceRegisterResponse.signing_key` 最严重**：服务端下发它就是为了让客户端签名请求，而当时**没有任何客户端读它**。**已补齐**：客户端现在会签，且有真进程联调 `signature_wire.rs` |
| `x-er-suppressed: loopback` | 找读方 | ✅ 没人读，但那是诊断用的响应头，不影响功能 |
| `x-request-id` | 找读方 | ✅ 客户端存进错误对象，供用户报障 |

**这一节的教训**：功能「实现了」要看**两端**。当时请求签名在 `security-acceptance` 里是 ✅、在缺口表里是 ✅、
在 `signature.rs` 里实现完整——但客户端根本不签。
`require_signature=true` 会让**所有现有客户端**在第一个受保护请求上被拒，
这个事实以前在配置注释里没写、在缺口表里被记成「已做」。

| 7 个 bool 配置开关 | 逐个查「config.rs 之外被读几次」 | ✅ 全部有读取方，没有死开关 |
| **免密默认关**（需求 §10 第 6 条） | 查三层默认值 + `decide_auto_approve` 的判定 | ✅ **默认确实是关的**：全局 `require_approval` 默认 true、设备 `policy` 默认 `approval`、自动放行还要「本地二次确认 + 运行期开关」。三层是**与**关系，任一不满足就不放行。补了两条用例钉住（`a_fresh_device_is_never_auto_approved`、`the_global_approval_switch_overrides_a_device_unattended_policy`） |

| 41 个服务端端点 | 拆成字面量段，逐段在客户端代码里找 | 当时 4 个没有任何客户端引用：`/client/posture`、`/networks/rotate`、`/sessions/:id/data-secret`、`/sessions/:id/data-token`。**已全部接上**（posture 由 `er-hostd` 上报、rotate 进了设置页、数据面两个是 `ControlClient` 的方法——但**只有方法没有调用方**，见 G32）。现在 `find-unwired.sh` 第四类报「✅ 所有端点都有客户端在调」 |
| `er-client-api::security_posture` | 找上报方 | ⚠️ 算得出来（调试器/未 strip 检测都在），但**没有任何客户端把它发给服务端**——`/client/posture` 零调用。**已接上**（`ControlClient::report_posture` + `er-hostd` 启动时报一次） |
| `er-data` 有没有被启动 | 找 `er_data::router` 的调用方 | ⚠️ **只在测试里**。数据面这个服务**没有任何产品二进制在跑**——不是「客户端没接」，是「服务端也没起」 |
| `er-client-api::autostart` | 找调用方 | ⚠️ plist 生成/安装/卸载/查询四个函数**全都没有调用方**（`autostart::` 全仓零引用）。G24 原来记「已做：开机自启」，实际只是「模块已实现」 |

| 日志里的凭据（R5） | 扫生产代码里所有 `tracing!`/`println!`，找含 token/secret/password/pin 的 | ✅ **31 处命中全是误报**：绝大部分是 `code = %err.code.token()`（错误码的方法名里带 token），其余是「关于 PIN 的消息」而不是 PIN 的值（如 `"wrong session PIN"` + `attempts_left`） |
| `er-core::logging::redact_opt` | 找调用方 | ⚠️ 没有调用方（`redact` 只在一条用例里用）。不是漏洞——只是没人需要脱敏某个值，因为根本没往日志里放 |

## 二·七、闸门审计：每个检查都验过「能红」

**为什么要做这件事**：`verify-all.sh` 有 23 项检查，但它们自己从来没被检查过。
2026-11-30 逐个破坏一次，看它会不会红。**12 个闸门里 6 个当时不会红。**

| 闸门 | 怎么破坏的 | 结果 |
|---|---|---|
| `check-test-deps.sh` | 把 `ER_TEST_DATABASE_URL` 指向关着的端口 | ✅ exit 1 |
| `check-test-modules.sh` | 注释掉 `mod tests;` | ⚠️→✅ 修好（两处 bug） |
| `check-error-codes.sh` | 删/注释一条客户端文案 | ⚠️→✅ 修好（两处 bug） |
| `check-doc-structure.sh` | 造一个断号列表 / 超列表格 / 死链 | ⚠️→✅ 修好 |
| `check-routes-doc.sh` | 只删 `POST /devices` 那一行 | ⚠️→✅ 修好（粒度太粗） |
| `check-auth-matrix.sh` | 只删 `("GET", "/api/v1/devices")` | ⚠️→✅ 修好（粒度太粗） |
| `check-i18n.sh` | 注释掉一条英文 | ⚠️→✅ 补了（tsc 本来也兜住） |
| `check-todos.sh` | 加一行裸 `TODO` | ✅ exit 1 |
| `check-acceptance.sh` | 删 §11 一条 / 清空理由 | ✅ exit 1 |
| `check-legacy.sh` | 给 `er-stream` 加 `er-net` 依赖 | ✅ exit 1 |
| `check-distribution.sh` | 移走 `LICENSE` | ✅ exit 1 |
| `check_bundled_binaries.sh` | `build/` 放一个不可追溯的二进制 | ✅ exit 1 |

`guard-test-schemas.sh` 按设计**非致命**（数不清时不阻塞），已在文件头说明。

### 五种「看起来在检查、其实没检查」

1. **退出码没传出去**：脚本里有多段检查，前面的失败被后面的成功覆盖（`sys.exit(1)` 只结束那个 python 块）。
2. **被注释骗**：正则直接扫源码，`// mod tests;` 也算「已声明」。凡是「在源码里 grep 某个东西」的检查都要先剥注释。
3. **一个方向不判失败**：`check-error-codes.sh` 的「服务端有、客户端没文案」原本只提示不失败——
   理由是「会落到未知错误兜底」，但那个兜底对用户就是「未知错误（ER-1234）」。
4. **粒度太粗**：只比路径不比方法。删掉 `POST /devices` 仍报「缺失 0 个」，因为 `GET /devices` 还在。
5. **注释与实现不符**：`check-auth-matrix.sh` 的注释写着「按方法 + 形状比对」，代码里只有形状。

**共同点：这五种都不会让 CI 红——因为那个闸门自己就是绿的。**

### 测量时的坑（我自己踩的）

- `bash script.sh | tail` 之后看 `$?` —— 那是 `tail` 的退出码，不是脚本的。**差点把 `check-distribution.sh` 误判成不能红。**
- 删文档行时按 `startsWith("| 8 |")` 找第一处，结果删到了 §10 的行而不是 §11 的，**以为 `check-acceptance.sh` 漏检**。

**「测量方法错了」和「被测对象错了」是两件事。**

## 二·八、文档与代码不符：核出来的 13 处

**为什么要核**：`security.md` 与 `acceptance.md` 是给人读的，**没有一个测试会因为它们写错而红**。
2026-11-30 把两份文档里每一句「具体断言」都对着代码核了一遍。

| # | 文档写的 | 代码实际 | 处理 |
|---|---|---|---|
| 1 | `security.md` §3.1 验证码「绑 IP 与 UA 指纹」 | `captcha.rs` 里没有任何 IP/UA 逻辑 | 删掉该说法（需求也没要求） |
| 2 | §3.2 配对 PIN「绑 session_id」 | 表里记了 `session_id`，`consume_device_pin` 的 WHERE 只按 `device_id` | 改为「记了但不校验」 |
| 3 | §3.2 设备令牌「换机器不可用」 | `require_fingerprint` 默认 `false` | 改为「默认不校验」 |
| 4 | §3.2 撤销「从 EasyTier 网络移除」 | 只往「待移出」队列记一笔 | 改为「标记待移出」（G37） |
| 5 | §5「撤销后**立即**失去入网资格」 | 同上 | 同上 |
| 6 | §6「撤销设备时要一并吊销」客户端证书 | 全仓无 `unpair` / `revoke_cert` | 改为「没有吊销」（G41） |
| 7 | §11 凭据表「设备令牌绑指纹」 | 同 #3 | 同 #3 |
| 8 | §11 凭据表「配对证书撤销时吊销」 | 同 #6 | 同 #6 |
| 9 | `acceptance.md` §10-1「撤销即失去入网资格」✅ | 同 #4 | 降 🟡 |
| 10 | §10-2 验证码「一次性、**绑定**、失败计数」✅ | 同 #1 | 去掉「绑定」 |
| 11 | §10-5 PIN「绑定 session_id」✅ | 同 #2 | 降 🟡 |
| 12 | §10-9「令牌绑指纹…指纹不符 403」✅ | 那段 403 包在 `if require_fingerprint` 里 | 降 🟡 |
| 13 | §14-8「撤销后入网失败、配对证书失效」🟡「需真机验」 | **不是「没验」是「做不到」** | 说明改成 G37/G41 |

### 规律：**「需要真机验」和「做不到」被混着写**

| 说法 | 含义 | 后续动作 |
|---|---|---|
| 需要真机验 | 换台机器就能验 | 排进 P11 |
| **做不到** | **代码里没有这条路** | **要改设计或给上游打补丁** |

写成前者，读者会以为「等有了机器就好」；实际是「等有了机器也还是不行」。

### 还有三处「统计过时」

| 位置 | 写的 | 实际 |
|---|---|---|
| `acceptance.md` §四 | 自动化测试 816 条 / 72 套 | 900 条 / 74 套（另 Web 83、Flutter 80） |
| `acceptance.md` §四 | 安全验收 8 ✅ / 1 🟡 / 1 ⛔ | 9 ✅ / 1 🟡 / 0 ⛔ |
| `acceptance.md` §9 + 计划 P11-T5 | 「8 小时没跑」 | 8 小时跑完了（`loadtest.md` §11） |

**数字不会自己报错。代码改了编译会红、测试少了用例会红，文档里的「816 条」永远绿——除非有人去数。**

## 二·九、同一件事的多个副本：一共 8 组

这个仓库最反复出现的一类问题是：**同一份事实被写了两遍以上**。每发现一组，就配一道闸门。

| # | 事实 | 副本在哪 | 闸门 |
|---|---|---|---|
| 1 | 端点清单 | `routes/mod.rs` ↔ 文档 §4 | `check-routes-doc.sh`（方法+路径逐对） |
| 2 | 鉴权级别 | `routes/mod.rs` ↔ `tests/auth_matrix.rs` | `check-auth-matrix.sh`（方法+形状逐对） |
| 3 | 错误码 | `er-core/error.rs` ↔ Dart `_texts` ↔ Web `ENTRIES` | `check-error-codes.sh`（三方） |
| 4 | 可重试 / 给不给重试按钮 | `ErrorCode::retryable` ↔ Dart `_retryable` ↔ Web `RETRYABLE` | 同上（客户端必须含 1005、码必须真实存在） |
| 5 | `detail` 白名单 | `SAFE_DETAIL_PREFIXES` ↔ 文档 §4.3 | 同上（两个方向） |
| 6 | 审计动作 | `service::audit_action` ↔ 文档 §4.2 ↔ 每个 `record_audit` 调用点 | `check-audit-actions.sh`（三段） |
| 7 | Redis 键前缀 | `redis_keys.rs` ↔ 所有调用点 | `check-redis-keys.sh` |
| 8 | doctor 检查项 | `er-cli/src/doctor` ↔ `docs/operations/doctor.md` | `check-doctor-checks.sh` |

### 每条闸门都验过「能红」

写闸门不难，难的是**确认它真的会红**。这个会话里 6 道闸门第一次写出来时并不会红：

| 失效方式 | 出现在 |
|---|---|
| 多段检查之间不传退出码 | `check-doc-structure.sh`、`check-test-modules.sh` |
| 正则被注释骗（`// mod tests;` 也算声明） | `check-test-modules.sh`、`check-error-codes.sh`、`check-i18n.sh` |
| 一个方向不判失败 | `check-error-codes.sh`（服务端有、客户端没有时只提示） |
| 粒度太粗（只比路径不比方法） | `check-routes-doc.sh`、`check-auth-matrix.sh` |
| 注释说 A、代码做 B | `check-auth-matrix.sh`（注释写「方法+形状」，代码只有形状） |
| 在整个文件里 grep，被同一文件的其他表骗 | `check-error-codes.sh`（重试表检查第一版） |

**共同点：这六种都不会让 CI 红——因为那个闸门自己就是绿的。**

### 这一组里挖出来的真问题

| 问题 | 后果 |
|---|---|
| `ws.connect` / `admin.*` 等 16 个审计动作是裸字符串 | 改名字会漏、文档列不全（后来补齐到 32 条） |
| 未知 `/api/*` 路径返回 200（SPA 回退接住） | 端点存不存在无法用探针判断 → 新增 `RouteNotFound`（ER-9009） |
| Web 错误码表缺 8 个、多留 1 个已删的 | 控制台对 8 个码显示兜底文案 |
| Dart 重试表缺 1005 | 限流时不给「重试」按钮，而它自己会解析 `retry_after` |
| `ErrorCode::retry_after()` 零调用 | 13 个可重试码不带等待建议 |
| Web 完全不读 `retry_after` | 同上，前端永远只说「请稍后再试」 |

## 三、死代码与「写了但没跑」

| 面 | 方法 | 结论 |
|---|---|---|
| 公开函数没人调 | 统计裸标识符引用 | ⚠️ 6 处：`verify_update_manifest`(G36)、`verify_self`(G30)、`permission_snapshot`(G24)、`PermissionsPage`(G24)、`fetchDevicePin`(G14)、`LocalGate::admit`(**G39**，暂停与本地确认从未生效) |
| 测试文件没被编译 | 每个 `tests.rs` 查父模块有无 `mod tests;` | ⚠️ **两处共 15 条用例从未运行**：`er-data/src/files/tests.rs`(9)、`er-server/src/db/tests.rs`(6)。`check-test-modules.sh` 守住 |
| 错误码注册了没用 | 统计 `ErrorCode::*` 引用 | ⚠️ 4 个。`DeviceAlreadyBound` **是真缺口**（文档承诺 2005 但代码没查）；`VersionUnsupported` 与 `ClientVersionTooOld` 重复→删；两个网络码→写明来源保留 |
| 审计动作注册了没用 | 统计 `audit_action::*` 引用 | ⚠️ `AUTH_REFRESH` 从没被引用——**换令牌不写审计**（攻击者拿到 refresh token 后必做的一步）。已补 |
| Redis 键常量 | 统计引用 | ✅ 15/15 都在用 |
| 限流规则 | 读模块 | ✅ 只有一条通用 `hit()`，没有死规则 |
| 信令变体 | 双向统计 | ✅ 服务端 9 种全发过、客户端 8 种全处理 |
| 请求 DTO 字段 | 统计服务端引用 | ✅ 35 个字段全被读 |
| `ServerConfig` 字段 | 统计 `config.*` 引用 | ⚠️ `easytier_network_name` **从没被读过**（网络名按账号派生）——配了不生效，已删并留说明 |
| `NetworkRecord` 字段 | 统计引用 | ✅ 7/7 在用 |
| `Capabilities` 字段 | 统计服务端引用 | ✅ 13/17 服务端不读，但这是**透传**（存库再返回给客户端做决策）。已写进结构体文档：「不是死代码，别删」 |

## 四、缺口表自身的可信度

| 面 | 方法 | 结论 |
|---|---|---|
| `known-gaps.md` 里 7 条 ✅ | 逐条核对代码 | ✅ **全部属实**，没有「说已修其实没修」 |

## 五、这条线的规律

审计做多了会发现反复出现的**三种病**：

1. **接缝**：每层都写了、都测了，拼起来是断的（连接按钮不发请求、审批永远等不到、输入没有接收方）；
2. **半真话**：每个字都对，组合起来让人得出错误结论（「已接」实际只是 API 就绪、「跑一次完整会话」实际只跑 legacy）；
3. **没人跑**：代码或测试写好了，但从没被执行（15 条用例、6 处函数、1 个闸门）。

三种病的共同点：**单元测试全绿，用户用不了。** 只有把路径完整走一遍、或者专门去数「谁引用了谁」，才会露出来。
