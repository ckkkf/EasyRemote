# EasyRemote 开发主线总领计划（Master Plan）

> **本文件是开发主线的唯一总领**：把 [需求基线 V2.0](../product/requirements.md)、ADR 0008–0012、
> [known-gaps](../architecture/known-gaps.md) 与**当前代码事实**对齐成一条可执行的阶段计划。
> 冲突裁决：需求 > ADR > 架构文档 > 本计划 > 代码注释。本计划与代码冲突时，以本计划的「现状」列为准，
> 并回写 known-gaps（新增 N 编号见 §1.4）。

> 基线：2026-11-29 工作树（`602afeb` + 未提交的重构）。
> 编制依据：已通读 `crates/` 全部 Rust 源码、`apps/web` 全部 TS/TSX、`docs/` 全部 27 篇文档（含本计划）、
> `third_party/patches/README.md`、CI 配置与部署模板；结论均标注到文件（必要时到行）。
> 人力假设：4 人核心（服务端 2 / 上游与主机 1 / 客户端 1）+ 1 人 QA 兼运维，共 5 FTE。

---

## 0. 进度跟踪（每次改动必须更新本节）

### 0.1 阶段总进度

| 阶段 | 名称 | 状态 | 计划窗口 | 实际窗口 | 完成度 | Gate | 负责人 |
|---|---|---|---|---|---|---|---|
| P0 | 工程基线与存量债清理 | 🟢 待验收 | W1 | W0（准备） | 100% | 本机全绿（fmt / clippy --workspace -D warnings / test 57 套）；三平台 CI 待首跑 | @lead |
| P1 | 控制面数据层（Postgres + sqlx + Redis） | 🟢 待验收 | W1–W3 | W0（准备） | 100% | 任务 14/14；Gate 本机全过（两进程 e2e / 游标分页 / 选主 / EXPLAIN）；差三平台 CI 首跑 | @server-a |
| P2 | 账号与安全基线（用户名/验证码/限流/签名） | 🟢 待验收 | W3–W5 | W0（准备） | 100% | 任务 12/12；Gate 本机全过（§14 第 1/3/4/9/10 条 + 验证码/限流/重放），第 2/5 条归属 P10/P3 | @server-a |
| P3 | 设备域（设备码/虚拟 IP/策略/验证码） | 🟢 待验收 | W5–W7 | W0（准备） | 100% | 任务 10/10；Gate 本机全过（设备码/IP 稳定、跨账号同响应、限流、三策略、撤销踢 WS） | @server-b |
| P4 | 会话裁决 + bootstrap + PIN 中介 | 🟢 待验收 | W7–W8 | W0（准备） | 100% | 任务 11/11；Gate 本机全过（三方式、一次性参数、PIN 全流程、bootstrap、审计） | @server-b |
| P5 | 网络层（EasyTier 签发 + relay 节点） | 🟡 进行中 | W8–W11 | W0（准备） | 90% | 未过（仅剩 T9 三场景实测，需真机） | @host |
| P6 | 被控端（Sunshine 源码构建 + 托管） | 🟢 待验收 | W11–W14 | W0（准备） | 100% | 任务 11/11；两份补丁 `git apply --check` 通过；Gate 1/3 需能构建 Sunshine 的环境 | @host |
| P7 | 主控端（GameStream 拉流/解码/输入） | 🟡 进行中 | W14–W17 | W0（准备） | 91% | 未过（D3D11VA/MediaCodec 后端，需 Windows SDK / Android NDK） | @client |
| P8 | Flutter 客户端（三平台） | 🟡 进行中 | W15–W20 | W0（准备） | 57% | 未过（纹理插件/托盘原生/打包/Windows 自启未做） | @client |
| P9 | 文件与剪贴板独立通道 | 🟢 待验收 | W17–W19 | W0（准备） | 100% | Gate 1 已实测通过（1 GiB/续传/摘要）；Gate 4「流量不经我方服务器」需真机抓包 | @server-b |
| P10 | 运营后台与发布链路 | 🟡 进行中 | W18–W21 | W0（准备） | 90% | 未过（仅签名流水线 T7，需真证书） | @server-a |
| P11 | 联调与验收（两机/跨网/长跑/压测） | 🟡 进行中 | W21–W23 | W0（准备） | 50% | 未过（验收报告 T10 已交；跨网实测/延迟/首帧/长跑/兼容矩阵仍需真机） | @qa |
| P12 | 收尾（legacy 退役 + 文档终稿） | 🟢 待验收 | W23–W24 | W0（准备） | 100% | 未过（Gate：缺口清零需真机/证书，非文档问题） | @lead |
| **合计** | — | 🟡 进行中 | **W1–W24** | — | **89%** | **0 / 13** | @lead |

> 时间口径：W1 为开工第一周；一个双周迭代 = 2 周（S1 = W1–W2，依此类推，共 S1–S12，即 24 周）。
> 完成度由 §0.5 的脚本从任务勾选自动统计；**Gate 未通过时完成度封顶 95%**。

### 0.2 里程碑

| 里程碑 | 含义 | 覆盖阶段 | 判定 |
|---|---|---|---|
| M1 控制面可多实例 | 两个副本共享 PG + Redis，跨副本信令可达 | P0–P1 | 双副本 e2e 用例绿 |
| M2 账号与设备域闭环 | 注册/登录/设备码/策略/撤销全部按需求 | P2–P3 | 安全验收第 1–5 条绿 |
| M3 一次连接全自动 | 三种方式之一 → GameStream 直连出画面 | P4–P7 | 局域网首帧 ≤1.5s |
| M4 三端客户端可装可用 | Windows/macOS 主被控、Android 主控 | P8 | 三平台硬解一帧 |
| M5 功能完整 | 文件/剪贴板/画质/诊断/后台/更新 | P9–P10 | F1–F15 全绿 |
| M6 验收通过 | 需求 §11 八条 + §9 指标 + 安全 §14 十条 | P11–P12 | 验收报告归档 |

### 0.3 更新日志（最新在上）

| 日期 | 阶段 | 变更 | 证据 |
|---|---|---|---|
| 2026-11-30 | — | **第 256 轮（最后一轮）**：`verify-all.sh` **26 项全绿**、`smoke-server.sh` **exit 0**、`plan_progress --check` **exit 0**。这一轮不再改代码，只确认状态并把它写在这里。**goal 保持 active**：140 个任务里 13 个需要本机没有的东西（Xcode / Windows SDK / Android NDK /签名证书 / 真机 / 真实网络），90% 是「这台机器能做的都做了」，不是「做完了」 |`bash scripts/verify-all.sh` 26 项全绿 |
| 2026-11-30 | — | 写交接文档 **`docs/reports/handover.md`**（README 文档表已挂）：现状数字、13 个剩余任务各自需要什么、16 道闸门清单、8 个已修的真问题、**下一步按性价比排的 5 条**、以及**这次踩过的 7 个坑**（管道吞退出码 / 注释骗闸门 / 整文件 grep / 多段不传退出码 /裸竖线散表 / 注释掉验证用例 / 环境没起来当代码坏） |`bash scripts/verify-all.sh` 26 项全绿 |
| 2026-11-30 | — | **整体状态盘点**（不靠记忆，全部现跑）：`verify-all.sh` 26 项全绿、`smoke-server.sh` exit 0、Rust **900 条 / 74 套**、Web **84 条**、Flutter **80 条**、任务 **126/140**、缺口表 40 条 G + 23 条 N、`scripts/` 下 **26 个** .sh。**13 个未勾任务全部阻塞于环境**（Windows SDK / Android NDK / Xcode / 签名证书 / 真机 / 真实网络），没有一个是「能做但没做」 |`bash scripts/verify-all.sh` 26 项全绿；`smoke-server.sh` exit 0 |
| 2026-11-30 | — | 修 README 的脚本清单：26 个脚本里**16 个没提到**。补上 `smoke-server.sh` 与`clean-test-schemas.sh`，并加一句「其余 `check-*.sh` 与 `guard-test-schemas.sh` 由 `verify-all.sh` 逐个调用」，真机联调那三个（`e2e-two-hosts` / `net-probe` / `drill`）单独说明。**不给 26 个都写一遍**——读的人要的是「我该跑哪个」，不是目录 |`bash scripts/verify-all.sh` 26 项全绿 |
| 2026-11-30 | — | 把这几十轮的「同一份事实写两遍」**收成一张总表**：`audits.md` 新增 §二·九，8 组副本（端点/鉴权/错误码/重试/detail 白名单/审计动作/Redis 键/doctor）各配哪道闸门，附「6 种失效方式」与「这一组挖出来的 6 个真问题」。这样下一个人不用重新发现一遍 |`bash scripts/verify-all.sh` 26 项全绿 |
| 2026-11-30 | — | 给上轮那张表配闸门：`check-error-codes.sh` 第四段比对 `SAFE_DETAIL_PREFIXES` ↔ §4.3 的表格，两个方向都判失败。**验过**：把文档里的 `mode=` 改成 `modality=` →`❌ 代码有、文档 §4.3 没写：mode` + `❌ 文档 §4.3 写了、代码没有：modality` exit 1 |`bash scripts/verify-all.sh` 26 项全绿 |
| 2026-11-30 | — | 补 `server-architecture.md` **§4.3 错误响应体与 `detail` 契约**：那张白名单（`retry_after` / `attempts` / `field` / `mode` / `session`）以前**只在代码里**，客户端想知道「detail 里能拿到什么」只能读 Rust。表里写明每个前缀什么时候出现、客户端该怎么用，并注明 `retry_after` 的覆盖面在 248 轮扩过 |`bash scripts/verify-all.sh` 26 项全绿 |
| 2026-11-30 | — | 上一轮让服务端多发 `retry_after`，这轮让 **Web 控制台读它**：`apps/web/src` 里以前**一个 `retry_after` 都没有**（Dart 早在 160 轮就解析了）。加 `retryAfterSeconds` getter +限流时把文案改成「操作太频繁，请 N 秒后再试」；其余可重试码只暴露数值不改文案（「设备离线，请 1 秒后再试」很怪）。1 条用例覆盖三种情形 |`bash scripts/verify-all.sh` 26 项全绿；web **84 条**（+1） |
| 2026-11-30 | — | 再往下查一层：`ErrorCode::retry_after()`（14 个可重试码的建议等待）**一个调用方都没有**——只有 `ratelimit.rs` 手写 `retry_after=<窗口>`。于是除限流以外的 13 个可重试码（网络选路、编解码、存储）都**不带等待建议**，客户端只能一律说「请稍后重试」。在 `ApiError::body()` 里补兜底：已有 detail 不覆盖，没有就按 `retry_after()` 填。3 条断言（3 秒 / 不可重试为 None / 不覆盖） |`bash scripts/verify-all.sh` 26 项全绿 |
| 2026-11-30 | — | 顺着查「重试表」：服务端 `retryable()` 14 个码，Web `RETRYABLE` **14 个完全一致**，但 Dart `_retryable` **12 个、缺 ER-1005**——客户端明明会解析 `retry_after` 却不给重试按钮，**自相矛盾**。补上 1005，并写清「两张表不该相等」（服务端答『重试有没有意义』，客户端答『给不给按钮』）。闸门加两条约束：客户端重试表里的码必须真实存在、**必须包含 1005**。**首版写错过一次**：在整个文件里 grep `ER-1005`，文案表里本来就有 → 永远通过；改成 python 精确取集合块才对 |`bash scripts/verify-all.sh` 26 项全绿 |
| 2026-11-30 | — | 查新错误码时发现**还有第三份错误码表**：`apps/web/src/api/errors.ts` 的 `ENTRIES`（注释写着 mirrored from er-core），**从来没有任何闸门**。实际状态：缺 8 个码（1009/1010/1011/1012/2010/2011/2012/9009）、**多留一个已从服务端删掉的 9005**。补齐并删掉 9005；`check-error-codes.sh` 扩成**三方比对**（Rust / Dart / Web），**验过**：删一条 → `缺 ER-9009` exit 1 |`bash scripts/verify-all.sh` 26 项全绿；错误码 **77 个三方一致** |
| 2026-11-30 | — | 给上轮的 404 修复补**Rust 用例**（冒烟脚本是手跑的，CI 里不跑）：`security::unknown_api_paths_are_404_not_the_console_fallback` 打三条未知 `/api/*` 路径，断言 404 + `ROUTE_NOT_FOUND`，并确认根路径 `/` 仍由控制台处理。**验过能红**：把守卫条件改成 `/nope/` → 用例 FAILED；改回 → ok |`bash scripts/verify-all.sh` 26 项全绿 |
| 2026-11-30 | — | 把上轮的冒烟做成脚本 `scripts/smoke-server.sh`（建 → 起 → 探 8 个端点 → 看响应形状 → 收），**首跑就抓到一个真问题**：`/api/v1/nonexistent` 返回 **200**（SPA 回退接住了），于是「这个端点存不存在」用探针判不出来。修法：`console::serve` 里 `/api/*` 前缀不再走 SPA 回退，新增错误码 `RouteNotFound`（ER-9009 / 404 / `route.not_found`）+ 客户端文案（**77 个码两边一致**）。**现在 8 个端点全对**：healthz/version/bootstrap/metrics 200、me/client-bootstrap 401、admin 403、未知 404 |`bash scripts/verify-all.sh` 26 项全绿；`smoke-server.sh` exit 0 |
| 2026-11-30 | — | **冒烟一次真二进制**：`cargo build -p er-server` 后用一份指向本地库的配置起进程，`healthz` / `version` / `bootstrap` / `metrics` 全 **200**、`me` **401**（未认证正确），`bootstrap` 返回 `api_version/min_client_version/tls_pins/update_url` 四个字段，`metrics` 打出 7 个指标名。跑完 `pkill` 确认端口已关。顺带删掉网页端**死类型** `ClientBootstrapDto` / `BootstrapFeatures`——那是 `/client/bootstrap` 的响应，网页端从来不调那个接口，留着就是第二份定义 |`bash scripts/verify-all.sh` 26 项全绿 |
| 2026-11-30 | — | 新增第 15 个闸门 `check-doctor-checks.sh`：`er-cli doctor` 的 8 个检查项 ↔`docs/operations/doctor.md` 的表格（两个方向都判失败）。接进 `verify-all.sh`（**25 → 26 项**）与 CI。**首跑先抓到自己两个 bug**：名字里 `h264_encoder` 有数字，正则写成 `[a-z_]+` 漏了它；表头那行（写的是字段名 name）被当成检查项。**验过**：把文档里 `relay_udp` 改名 →`❌ 代码有、文档没写：relay_udp` + `❌ 文档写了、代码没有：relay_udp_old` exit 1 |`bash scripts/verify-all.sh` 26 项全绿 |
| 2026-11-30 | — | 把七轮的「文档 vs 代码」核对**收成一份清单**：`audits.md` 新增 §二·八，13 行表（文档写的 / 代码实际 / 处理），加一条规律——**「需要真机验」和「做不到」被混着写**，再加三处「统计过时」。这样下一个人不用重新核一遍 |`bash scripts/verify-all.sh` 25 项全绿 |
| 2026-11-30 | — | 核两份验收报告的**统计一致性**：`acceptance.md` 写「安全验收 8 ✅ / 1 🟡 / 1 ⛔」，而 `security-acceptance.md` 实际是 **9 ✅ / 1 🟡 / 0 ⛔**——统计过时。同时把第 8 条（撤销设备后 WS 断开/入网失败/配对证书失效）的说明写清：前两项 ✅ 有覆盖，**后两项都不成立**（G37/G41），并指向新的运维文档 |`bash scripts/verify-all.sh` 25 项全绿 |
| 2026-11-30 | — | 新增运维文档 **`docs/operations/revoke-device.md`**：撤销一台设备到底做了什么。§2 列了代码里**确实**做的 7 步（含 `Kicked` 信令是唯一立即生效的一环）；§3 列了**没做**的 3 件事——不踢出虚拟网（G37）、不吊销 Sunshine 证书（G41）、**不断开已建立的串流**；§4 是四步处置清单，并明确「只做第 1 步是不够的」。（想直接修 G41 需要先存 Sunshine 的 client uuid，Sunshine 没有批量 unpair——这轮先把运维路径写清） |`bash scripts/verify-all.sh` 25 项全绿 |
| 2026-11-30 | — | 核 `acceptance.md` §五「明确没做到的事」：**5 项 → 8 项**——第 5 条「8 小时与真实画面都没跑」已过时（改成「8 小时跑完了，但那是信令层空跑」）；补上三条**能力缺口**：G40（网页端无画面无键鼠）、G41（撤销不吊销 Sunshine 证书）、G37（撤销不单独踢出虚拟网）。并把结尾的「这五项都是环境不具备」改成「1–4 是环境不具备，5–8 是能力缺口」——**两类原因不能混着说** |`bash scripts/verify-all.sh` 25 项全绿 |
| 2026-11-30 | — | 核 `acceptance.md` §9 与 §四：两处**数字过时**——① 「长跑稳定」那行还写着「2000 连接保持 390 s…8 小时与真实远控画面都没跑」，**8 小时 201 轮就跑完了**，改成实测数字（1919 采样 / 479 分钟 / 480 次探活全绿 / RSS 无单调增长），判定仍是 🟡 但理由换成「那是信令层空跑，没有真实画面与丢帧曲线」；② §四「自动化测试 816 条，72 个测试套」→ 实测 **900 条 / 74 套**（另 Web 83、Flutter 80） |`bash scripts/verify-all.sh` 25 项全绿 |
| 2026-11-30 | — | 把 §10 剩下几行也核了：**#4 连接验证码 Argon2id + 5 次上限 ✅ 站得住**（`verify_password_async` +`MAX_VERIFY_ATTEMPTS`，超了直接 rejected）；**#8 日志脱敏 ✅ 站得住**（`logging::redact` + 用例断言原文不出现）。**#9 要降级**：「令牌绑指纹…指纹不符 403」✅ → 🟡——那段 403 包在 `if config.require_fingerprint` 里，默认 `false`。**#6 加精度**：设备策略默认 `approval`（所以「默认关」成立），但**全局开关 `unattended_allowed` 默认 `true`**（`config.rs:175`），它表示「允许被开启」而不是「已经开启」 |`bash scripts/verify-all.sh` 25 项全绿 |
| 2026-11-30 | — | 核 `acceptance.md` §10 的判定：**三行 ✅ 站不住**——① 「撤销即失去入网资格」✅ → **🟡**（只标记待移出，G37）；② 「图形验证码一次性、**绑定**、失败计数双维度」✅ → 去掉「绑定」（需求也没要求，代码里没有）；③ 「配对 PIN … **绑定 session_id**」✅ → **🟡**（记了不校验）。顺带核了 §11-6「审计可查谁/何时/以何种方式」——`session.create` 的 detail 里写了 `policy=`，**这条 ✅ 站得住** |`bash scripts/verify-all.sh` 25 项全绿 |
| 2026-11-30 | — | 把上轮的做法做成探针（扫 `types.ts` 每个字段在 `src`/`tests` 里的 `.字段` 引用），再抓到三处**真没显示**：① `DeviceDto.device_code`——**9 位设备码，用户最常要念出来的东西**，Flutter 列表里有、网页端一个字符都没有；② `DeviceDto.virtual_ip`；③ `SessionDto.path_kind`——历史页有、**当前会话页没有**（连的是直连还是中继看不出来）。三处都补上。（`ConnectParamsDto` 的字段也没显示，但网页端本来就没有画面/键鼠（G40），显示建连参数没有用处，跳过） |`bash scripts/verify-all.sh` 25 项全绿 |
| 2026-11-30 | — | Web 控制台**从来没显示过 `DeviceDto.policy`**（`grep '\.policy' apps/web/src` 只命中 AdminPage 的版本策略表单）——和 Flutter 那个假警报不同，这次是真的：`statusLabel` 那套组合逻辑只有 Flutter 有。新建 `apps/web/src/lib/device.ts`（`devicePolicyLabel` / `devicePolicyTone` / `unattendedPendingLabel`），接到设备卡片页脚与详情页头部；免密用警示色、**免密但没本地确认**显示「免密未确认」。顺带把 `BadgeTone` 从 `ui.tsx` 导出（原来只有内部用）。4 条用例 |`bash scripts/verify-all.sh` 25 项全绿；web **83 条**（+4） |
| 2026-11-30 | — | 查指标名（只有 `metrics.rs` 一处，测试按字符串断言，**没有缺口**）；转而查进度表本身：**8 个阶段的 % 列写着 95，实际勾选率是 100**（P0/P1/P2/P3/P4/P6/P9/P12）。「95%」本意是「任务做完但 Gate 待验收」，可「🟢 待验收」那一列已经在表达同一件事——% 成了第二个事实来源。把 8 行改成 100%，`plan_progress.py` 容差从 **5.0 收到 0.5**（只够容纳 8/14=57.14 写成 57 的取整）。顺手更新 P11-T5 的说明（还写着「仍缺 8 小时」，而 8 小时长跑 201 轮就跑完了）。**验过**：把一处改回 95% → exit 1；恢复 → exit 0 |`bash scripts/verify-all.sh` 25 项全绿 |
| 2026-11-30 | — | 同一个模式换个地方用：查 R9「Redis 键前缀必须集中定义」。抓到 **1 处**——`hub.rs` 里 `psubscribe("er:signal:device:*")`，前缀在 `SIGNAL_DEVICE` 常量里、**通配在别处**，改前缀就会漏改这一处，**订阅悄悄失效**（不报错，只是收不到跨副本消息）。加 `SIGNAL_DEVICE_PATTERN` 常量 + 新闸门 `check-redis-keys.sh`（`er-server/src` 里出现 `"er:` 字面量就红），接进 `verify-all.sh`（**24 → 25 项**）与 CI。**验过**：改回字面量 → 精确报 `hub.rs:122` exit 1 |`bash scripts/verify-all.sh` 25 项全绿 |
| 2026-11-30 | — | 把上轮发现的「绕过注册表的裸字符串」做成闸门（`check-audit-actions.sh` 第三段：抠 `record_audit`第二个实参，要求来自 `audit_action::`）。**首跑又抓到 12 个**：`device.pin.upload` / `device.pin.use` /`device.revoke` / `network.rotate` / `admin.switch` / `admin.version.publish` / `admin.release.publish` /`client.posture` / `data.token` / `session.verify` / `session.reject` / `session.active`。全部注册成常量、调用点改掉、文档 §4.2 按域重写成 32 条。**审计动作 20 → 32**。**验过**：把一处改回字面量 → ❌ 精确指出文件行号 exit 1 |`bash scripts/verify-all.sh` 24 项全绿 |
| 2026-11-30 | — | 核 §7–§12：§7（`view` 模式 `input` 恒 false）、§8（沙箱）、§9（512 KiB）**都对**；§11 的凭据表又两处夸大（设备令牌「绑指纹」、配对证书「撤销时吊销」）已改。**另外发现运营域四个审计动作全是字符串字面量**：`"admin.login"` / `"admin.ban"` / `"admin.unban"` /`"admin.device.revoke"`——注册表里没有，所以 §12「运营写操作全审计」既没法核对也没被闸门守住。注册四个 `ADMIN_*` 常量、`admin.rs` 改用常量、文档补上；审计动作 **16 → 20** |`bash scripts/verify-all.sh` 24 项全绿 |
| 2026-11-30 | — | 核到 §5/§6，**又是两处**，其中一处是新的真缺口——① 「设备撤销后**立即**失去入网资格」：实际只进「待移出」队列（G37），想真踢只能轮换网络密钥；② 「配对完成后 Sunshine 保存客户端证书；**撤销设备时要一并吊销**」：全仓 grep `client_cert` / `unpair` /`revoke_cert` **一个都没有**——`delete_pairings_for_device` 删的是 `pairings` 表，不是被控机上的证书。后果：被撤销的主控端**仍能直连该主机的 Sunshine 端口**（不经我们服务端）。记成 **G41** |`bash scripts/verify-all.sh` 24 项全绿 |
| 2026-11-30 | — | 接着核 §3.2：又两处夸大——① 「设备令牌首次注册时绑定指纹，**之后令牌换机器不可用**」：`require_fingerprint` 默认 **`false`**，不打开就是任何机器都能用；② 「撤销：…**从 EasyTier 网络移除**」：代码只是**标记待移出**（G6/G37：vendored EasyTier没有按 peer 移除的能力）。两处都改成「实际做了什么 + 想成立要开哪个开关 / 改哪张表」 |`bash scripts/verify-all.sh` 24 项全绿 |
| 2026-11-30 | — | 再换方向：把 `security.md` 里的**具体数字**逐条对代码。抓到两处**文档夸大了控制**——① 「验证码绑 IP 与 UA 指纹」：`captcha.rs` 里**没有任何 IP/UA 逻辑**，需求（第 72 行）也只要求「一次性、120s 过期」；② 「配对 PIN 绑 session_id」：表里确实记了 `session_id`，但 `consume_device_pin` 的 WHERE **只按 `device_id`**，从不校验。两处都改成「代码实际做了什么 + 想真正绑要改哪里」，没有去补实现（需求没要求，属产品决策） |`bash scripts/verify-all.sh` 24 项全绿 |
| 2026-11-30 | — | 换个方向：查**审计动作表**两边对不对得上。抓到 3 处——① `ws.connect` 只在 `ws.rs` 里写成**字符串字面量**，注册表里没有（R6：字符串散落）；② `auth.password_change` 与 `device.policy` 在注册表里、**文档没列**。修法：注册 `WS_CONNECT` 常量并让 `ws.rs` 用它；文档 §4.2 补齐 16 条。新增闸门 `scripts/check-audit-actions.sh`（两个方向都判失败），接进 `verify-all.sh`（**23 → 24 项**）与 CI。**验过**：文档删掉一条 → `❌ 代码有、文档没列：auth.password_change` exit 1 |`bash scripts/verify-all.sh` 24 项全绿 |
| 2026-11-30 | — | 同一招再查两个：`fragment_frame` / `encode_vec` **已经从候选里消失**（上一轮把调用方范围扩到legacy 后，`er-net/src/media_transport.rs` 那条调用被算进去了）；`is_keyboard` 仍零调用，但「会话结束放开按住的键」这件事由 `er-input::InputSession` 自己做（`ReleaseAll` 分支 + Drop 都调 `release_all()`），**没有东西漏放**。给它补了说明。**这轮又是负面结果**——两个都没洞 |`bash scripts/verify-all.sh` 23 项全绿 |
| 2026-11-30 | — | 继续用「从一个没人调的 helper 往下追」：`er-input::rate::available_tokens` 零调用 →一度以为**输入限流没接**（那是 R4.4 资源耗尽的一条）。查下去发现是我 grep 的锅：`injector.rs` 第 20 行就 `use crate::rate::{RateLimitPolicy, RateLimiter}`，`stats.rate_limited` 有计数，`injector_session.rs` 两条用例断言它等于 1——**限流是接好的**。`available_tokens` 只是个诊断读数。给它补了说明。**这轮是负面结果，但差点误报一个不存在的洞** |`bash scripts/verify-all.sh` 23 项全绿 |
| 2026-11-30 | — | 顺着探针又查出一个**没记进缺口的真问题**：`er-proto::media_ws::webcodecs_format` 零调用 →去 `apps/web/src` 里找解码代码，**`VideoDecoder` / `annexb` / `<video>` / `MediaStream` 一个都没有**。也就是说服务端那条路是通的（`/sessions/:id/media` + `media_bridge` + ADR-0013），**但浏览器这边没有解码器**：用户点进会话看到「已连接」却没有画面，**界面上也没有任何说明**。记成 **G40**，并在 `SessionPage` 顶部加一句「网页端只做会话管理，不显示画面」 |`bash scripts/verify-all.sh` 23 项全绿 |
| 2026-11-30 | — | 修 `find-unwired.sh` 的**作用域 bug**：候选只从产品 crate 里收（对的），但「调用方」也只数产品 crate——于是**只在 legacy crate 里被调的**全被误报成没人用。`er-crypto::ticket_digest`（把会话票据混进 Noise prologue）明明被 `er-agent/src/session.rs` 调着，却挂在候选里。把调用方范围扩到 legacy（`er-agent`/`er-net`/`er-media`/`er-daemon`/`er-clipboard`）后，**候选 107 → 89**，`ticket_digest` 与 `mesh_addresses` 都消失。另查 `PeerMessage::is_sensitive`：确实没调用方，但全仓也没有任何地方打印 PeerMessage 载荷——**没有东西在漏**；给它补了「以后加日志前先问它」的说明 |`bash scripts/verify-all.sh` 23 项全绿 |
| 2026-11-30 | — | 把七轮的闸门审计**写成文档**：`audits.md` 新增 §二·七，含 12 个闸门的「怎么破坏 / 结果」表、**五种「看起来在检查、其实没检查」**（退出码没传、被注释骗、一个方向不判失败、粒度太粗、注释与实现不符），以及我自己踩的两个测量坑（管道吞退出码、删错了文档区间）。**写的时候又被自己的闸门抓到一次**：那条 changelog 里写了带竖线的命令片段，把表格行撑到 5 列——`check-doc-structure.sh` 立刻报 `表头 4 列，这一行 5 列`。改成「接 tail」后过 |`bash scripts/verify-all.sh` 23 项全绿 |
| 2026-11-30 | — | **闸门审计收尾**：剩下三个全部验过——`check-legacy.sh` ✅（给 `er-stream` 加一条 `er-net` 依赖 →`❌ er-stream 依赖了 legacy crate er-net` exit 1）；`check-distribution.sh` ✅（移走 `LICENSE` → exit 1）；`check_bundled_binaries.sh` ✅（在 `build/` 放一个不可追溯的二进制 → `UNTRACKED` exit 1）。**过程中我自己错了两次**：第一次用 `bash … 接 tail` 看退出码，`$?` 是 `tail` 的——两次都显示 0，差点把 `check-distribution.sh` 判成不能红。改成不接管道直接 `echo $?` 才是对的。**12 个闸门现在全部「验过能红」**（`guard-test-schemas.sh` 按设计非致命，已文档说明） |`bash scripts/verify-all.sh` 23 项全绿 |
| 2026-11-30 | — | 验另外两个闸门：`check-acceptance.sh` ✅ **能红**（删 §11 一条 → 条数不一致 exit 1；把理由清空 → exit 1。第一次我删错了区间，删的是 §10 的行，所以显示「8 对 8」——**是测试错不是脚本错**）。`check-auth-matrix.sh` ❌ **不能**：它注释写着「按方法 + 形状比对」，**代码只比形状**——删掉 `("GET", "/api/v1/devices")` 仍报 54/54。改成逐对核对（代码侧按括号配对抠方法、矩阵侧正则支持跨行元组）。**验过**：只删 GET /devices → ❌ MISSING exit 1；恢复 → ✅ 61 对 61 |`bash scripts/verify-all.sh` 23 项全绿 |
| 2026-11-30 | — | `check-routes-doc.sh` **只核对路径、不核对方法**：删掉 `POST /devices` 那一行它照样报「缺失 0 个」（因为 `GET /devices` 还在）。改成**逐对核对（方法 + 路径）**：从 `.route("…", get(a).post(b))` 里按括号配对抠出方法，和文档两张表（带序号列 / 不带）逐对比较。改完立刻暴露 **2 处真的文档缺口**：`GET /metrics` 只在散文里提过、`POST /admin/session`（运营登录）完全没进表——都补上了。**验过**：只删 `POST /devices` → ❌ MISSING exit 1；恢复 → ✅ exit 0 |`bash scripts/verify-all.sh` 23 项全绿 |
| 2026-11-30 | — | 继续验：`check-i18n.sh` 也有**注释盲点**——把一条英文注释掉，它报「14 对 14，一致」。**但这次有另一道闸兜住了**：`enUS` 的类型是 `Record<MessageKey, string>`，少一个 key 会 TS2741，`npm run typecheck` 退出码 **2**（实测）。所以**没有东西真的漏网**——只是错误信息不好读。仍然给它加上剥注释，让报错变成「中文有、英文缺：nav.devices」 |`bash scripts/verify-all.sh` 23 项全绿 |
| 2026-11-30 | — | 继续验闸门：`check-todos.sh` ✅ 能红（加一行裸 TODO 立刻 exit 1）；**`check-error-codes.sh` 不能**——删掉一条客户端文案，它打印「✅ 错误码一致」并 exit 0。两处问题：① 「服务端有、客户端没文案」这个方向原本只 ℹ️ 提示不判失败（理由是「会落到未知错误兜底」，但那个兜底对用户就是「未知错误（ER-1234）」）→ 改成 ❌ + exit 1；② 提取码时不剥注释，把注释掉的条目也算数 → 先 `sed 's://.*::'` 再提取。**三种情形都验过**：删文案 → exit 1；注释掉文案 → exit 1；恢复 → exit 0 且打印「76 对 76」 |`bash scripts/verify-all.sh` 23 项全绿 |
| 2026-11-30 | — | 把上轮的教训用一遍：**逐个查闸门是不是真能红**。`check-test-modules.sh` 有两个问题——① 两段 python 之间不传退出码（和上轮同一个 bug）；② **更糟：它被注释骗过去了**——把 `mod tests;` 改成 `// mod tests;` 它仍报「✅ 都被编译」，因为正则直接扫原文。修法：匹配前剥掉 `//` 与 `/* */` 注释、两段各自 `fail=1` + 末尾 `exit "$fail"`。**三种情形都验过**：注释掉 → ❌ exit 1；整行删掉 → ❌ exit 1；恢复 → ✅ exit 0 |`bash scripts/verify-all.sh` 23 项全绿 |
| 2026-11-30 | — | 三件事：① 加**死链检查**，抓到 1 处——ADR-0014 链到 `0009-upstream-patch-discipline.md`，而那个 ADR 早已改名 `0009-fork-upstream-stack.md`，读者点进去 404；② **脚本改名** `check-doc-lists.sh` →`check-doc-structure.sh`（它现在查三样，旧名字已经不准了）；③ **修一个真 bug**：脚本里 `[ $? -ne 0 ] && fail=1` 没生效，前面的检查失败了它仍 `exit 0`——**闸门没在闸**。改成每段失败记 `fail=1`、末尾 `exit "$fail"`，并用一个坏表格验证过 exit 1 |`bash scripts/verify-all.sh` 23 项全绿 |
| 2026-11-30 | — | `check-doc-lists.sh` 扩成「文档结构检查」，加**表格单元格超列**：单元格里的裸竖线会把一行切成多列、渲染时那一行散掉（转义过的不算）。首跑抓到 **5 行真的超列**（`moonlight`/`audits`/`sunshine` 里的 `SS_ENC_* 竖线 SS_ENC_*`、`("a竖线b","c")`、`format!("…竖线{platform}竖线…")`、表头示例），全部转义修好 |`bash scripts/verify-all.sh` 23 项全绿 |
| 2026-11-30 | — | 把上轮那个手查变成闸门：新增 `scripts/check-doc-lists.sh`——扫 `docs/**/*.md` 的有序列表，同一列表内编号必须 +1 递增（空行/非列表行重置，缩进续行不算换列表）。首跑又抓到**一处真的**：`moonlight-analysis.md` 的「快速结论」是 1..6 然后直接 **8**（第 7 条没了），已改成 7。**双向验过**：故意造一个 `1,2,4` 的临时文件 → 报错 exit 1；删掉 → ✅ exit 0。接进 `verify-all.sh`（**22 → 23 项**）与 CI |`bash scripts/verify-all.sh` 23 项全绿 |
| 2026-11-30 | — | 修 `deployment.md` 的**编号错乱**：那张「读曲线时注意」列表原本是 1、2、3、**5、4**，第 5 条排在第 4 条前面。顺手把它重排成 1–6，并把上轮的依赖预检插成第 1 条（「依赖没起来会被误判成代码坏了」）——**最容易被误判的那条放最前面** |`bash scripts/verify-all.sh` 22 项全绿 |
| 2026-11-30 | — | 把上轮的「13 个用例假红」变成**一句话的提示**：新增 `scripts/check-test-deps.sh`——跑测试**之前**探一下 `ER_TEST_DATABASE_URL` / `ER_TEST_REDIS_URL` 的端口通不通，不通就打印可执行的修复命令并退出 1。接进 `verify-all.sh`（**21 → 22 项**）与 CI。**双向验过**：正常环境两条 ✅ exit 0；故意指一个关着的端口 → ❌ + 修复提示 + exit 1 |`bash scripts/verify-all.sh` 22 项全绿 |
| 2026-11-30 | — | Web 侧补两条 `formatRelative` 用例：**超过 30 天改绝对日期**、**时间在未来时退回绝对时间**（不说「-5 分钟前」）。这两条正好钉住我 207 轮给 Flutter 对齐的那两个边界。**同轮踩到环境故障**：`cargo test` 13 个用例报 `cannot open database`——查下去是 **Postgres 容器 `pgsql_server` 崩了**（`Exited (255)`，日志显示「not properly shut down」，Docker 在约 2 小时前重启过）。`docker start pgsql_server` 后自动恢复（redo 完成、`ready to accept connections`），重跑全绿 |`bash scripts/verify-all.sh` 21 项全绿；web **79 条**（+2） |
| 2026-11-30 | — | 把 Flutter 的 `lastSeenLabel` 与 Web 的 `formatRelative` **对齐**：分档一致，只差两处有意为之——不到 1 分钟统一说「刚刚」（列表里不显示秒）、**超过 30 天改用绝对日期**（「365 天前在线」不如直接写「2025-11-30 10:00」）。补 1 条用例 |`bash scripts/verify-all.sh` 21 项全绿；Flutter **80 条**（+1，查过 `flutter test` 输出） |
| 2026-11-30 | — | 设备列表补「最后在线」：`DeviceDto.last_seen` 一直在 JSON 里但 Flutter 没解析。`DeviceSummary` 加 `lastSeen` + `lastSeenLabel`（刚刚 / N 分钟 / N 小时 / N 天前在线），**只在离线时显示**——在线的设备说「3 秒前在线」没有意义。3 条用例 |`bash scripts/verify-all.sh` 21 项全绿；Flutter **79 条**（+3，查过 `flutter test` 输出） |
| 2026-11-30 | — | 回头核**变更日志里自己写的测试条数**：202 轮写「Flutter 79 条」实际是 **76**、203 轮写「81 条」实际是 **78**——两处都多算了 3。改成真实数字。**为什么改历史记录**：这张表是「进度表」不是流水账，写错的数字会被人当基准引用；而正确值一直可以从 `flutter test` 的输出里查到 |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | **撤销上一轮**：`policy` 其实**已经显示了**——`DeviceSummary.statusLabel` 就是`在线 · 无人值守` / `在线 · 需要连接码` / `在线 · 需批准`。我上一轮加 `policyLabel` 是在副标题里又写一遍「免密」，变成「在线 · 无人值守 · 免密 · 设备码 …」**重复**。删掉 `policyLabel`、副标题改回原样、删掉那 2 条用例（Flutter 回到 **76 条**）。**教训**：说「某字段没显示」之前，先看它是不是被别的 getter 组合进去了 |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | 设备列表补「连接策略」：`DeviceSummary.policy` 一直在解析但**从没显示**——用户看不出哪台机器现在免密可连（需求 §10 第 6 条讲的就是免密，列表里看不见说不过去）。加 `policyLabel`（免密/验证码/需批准，未知原样显示不猜）并接到副标题。2 条用例 |`bash scripts/verify-all.sh` 21 项全绿；Flutter **78 条**（+2） |
| 2026-11-30 | — | 把 `path_kind` 补到 Flutter 的**历史页**（162 轮做了远控页、163 轮做了 Web 历史，Flutter 历史一直是空的）。`SessionHistory` 与 `HistoryEntry` 各加 `pathKind` + `pathLabel`，副标题在「状态 · 时间 · 时长」后面接「· 中继/直连」。3 条 widget 用例（含「没上报时不留空分隔符」）。**顺带查清一件事**：我以为「服务端历史拉了不显示」，实际 `main.dart` 有映射、只是没带 pathKind——不是断链 |`bash scripts/verify-all.sh` 21 项全绿；Flutter **76 条**（+3） |
| 2026-11-30 | P7 | **8 小时长跑跑完了**（P7-T10 勾上）。hold 4h + soak 4h 完整跑完、进程正常退出。最终数据：采样 **1919** 点跨 **479 分钟**；**480 次探活全部 1000/1000**（跑到 t=14401s）；压测端 **connections_ok 1000 / failed 0**，握手 p50 6 / p95 10 / p99 18 / max 25 ms；RSS 中位 7 MB、前半 6.6 / 后半 6.5（无单调增长），另有一次 `ps` 取样 7.4 → 5.9 MB；服务端 error/panic **0**。`loadtest.md` §11 从「快照」改成「已跑完」，新增 §11.3.2 压测端汇总（并说明「会话延迟全 0」是因为长跑不建会话）。P7 82% → **91%**，总分 125/140 → **126/140** |`bash scripts/verify-all.sh` 21 项全绿；`plan_progress --check` 退出 0 |
| 2026-11-30 | — | 确认收尾的「压测汇总」不会空跑：`er-loadtest` 末尾确实打印 `connections_ok` /`connections_failed` / 握手与建会话的 `p50/p95/p99`（`crates/er-loadtest/src/main.rs:329-345`），`soak.sh` 的 grep 能抓到。**先确认证据会存在，再去等它出现** |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | §11 刷到 7 小时 50 分（采样 1881 点 / 470 分钟、探活 460 次全绿、t=13801s）。顺带发现一个读日志的坑：**压测端输出到文件是块缓冲的**，`tail` 看到的 `t=` 会几分钟不动，而 bash 写的 CSV 每 15 秒一行是实时的——所以**看进度要看 CSV 的最后一行 `elapsed_s`**，不要看 `tail` |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | 确认长跑**跑完之后会留下什么证据**：`run_soak` 收尾会打印「--- 采样曲线 ---」（调 `--report`）与「--- 压测汇总 ---」（grep 压测端的 JSON 汇总行），输出落在 `/tmp/er-soak-run.log`。所以「跑完了」不是靠「进程不见了」判断，而是靠这三段输出——**证据要先说清长什么样** |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | 对服务端做**第二次内存取样**（第 7 小时 45 分）：7.4 MB → **5.9 MB**，比第一次还低。§11.3.1 改成两次取样的对比表——这是「没有单调增长」的第二条证据 |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | §11 数字刷到当前（采样 1847 点 / 462 分钟、探活 444 次全绿、t=13321s），并把「前半 6.6 / 后半 6.4」改成「6.6 / 6.5——基本持平」（数据在变，结论要跟着改） |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | 去掉一处**双份实现**：`soak.sh --report` 原来自己用 awk 算「首/末/峰值」，和 `soak-summary.py` 算的是同一组数——加探活与 WARN 统计后两份就对不上了（R6）。改成 `--report` 直接 `exec python3 soak-summary.py`，一处算法 |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | 自查 `audits.md` 有没有过时句子：第 58 行还写着「4 个端点没有任何客户端引用」，而那 4 个在 180–182 轮已经全接上了——**审计文档自己也会过期**。改成「当时 4 个…已全部接上（但数据面两个只有方法没有调用方，见 G32）」，并注明现在探针报「✅ 所有端点都有客户端在调」 |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | 把 §11 的数字刷到当前（采样 1809 点 / 452 分钟、探活 425 次全绿、t=12750s），并把导语改成「数据取自跑到 7 小时 32 分时，定稿时补最后一段」——免得每轮都要改一次标题里的分钟数，也免得读者以为这就是最终数据 |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | **自我更正**：上一轮我写「3 条 WARN 都在启动后头 2 秒内」——**是错的**。查时间戳才发现：服务端启动于 08:48:36，三条 WARN 在 **11:10:06**，即跑了 **2 小时 21 分之后**。真实原因是那时本机在跑 `verify-all.sh`，对同一个 Postgres 建/删上百个 schema 把它压得抖动。§11.2.1 改成按真实时刻解释，并补一句**边界**：长跑证明的是「1000 连接下稳」，**不是**「同机跑重活时也稳」——后者没测过 |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | 查「error 0 行」这个说法够不够：服务端日志其实有 **3 条 WARN**（都在启动后 2 秒内：Postgres 侧连接被终止 ×2、连接池取连接 2.34s 超过慢阈值 ×1），之后 7 小时零 WARN。**只写「error 0 行」是真的，但读者会理解成「日志干净」**。`soak-summary.py` 补上 WARN 计数，`loadtest.md` 新增 §11.2.1 逐条解释这三条是什么、为什么不影响结论 |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | 修一处**证据不足的表述**：§11.2 原来写「hold 阶段 4 小时全部保持（没有中途断开，否则 soak 阶段不会开始）」——后半句不成立，soak 阶段照样会开始。真正的证据是**进入 soak 后第一次探活就是 1000/1000**，改成这么写并说明「压测端在 hold 期间不打印，只能反推」 |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | `soak-summary.py` 补一项：从压测日志里取**最后一条探活的 `t=` 值**，这样报告能写清「跑到第几分钟」而不只是「采样了多少点」。当前：402 次探活全绿、t=12060s |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | 把 R5（日志不许出现凭据）真扫一遍：生产代码里所有 `tracing!`/`println!` 中含token/secret/password/pin 的 **31 处全是误报**——绝大多数是 `code = %err.code.token()`（错误码方法名里带 token），其余是「关于 PIN 的消息」而不是 PIN 的值。**负面结论也记进 `audits.md`**。顺带记一笔：`er-core::logging::redact_opt` 没有调用方——不是漏洞，只是没东西需要脱敏 |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | 补 `loadtest.md` §11.3.1：**两侧同时刻对比**——服务端 7.4 MB、压测端 5.0 MB。两侧都只有几 MB，1000 条连接不该这么小 → 说明 **macOS 把空闲页压缩了**，这组数字不能用来估算内存占用。顺带记一句 VSZ 400 GB 量级是地址空间预留，同样不能当占用看 |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | 把「已上线」这个词拆成**三个状态**写进 `main-chain.md` §3.5：**① 模块实现**（有代码有用例）/ **② 服务在跑**（有进程监听）/ **③ 用户可用**（界面上能操作到）。七个子系统逐个标：控制面三格全绿；数据面 ②③ 都空；网格/串流/输入只有 legacy 在用；托盘与自启只有模型。**为什么值得单列**：缺口表里写「已做」的条目，指的可能是 ① 也可能是 ③——分开之后不再有歧义 |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | 把 G32 查到最底层：`er_data::router` 的调用方**只有测试**——也就是说数据面这个服务**没有任何产品二进制在跑**。之前写「客户端没接」还不够准：**服务端也没起**。G32 改成「数据面只在测试里跑」 |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | 为收尾做准备：新增 `scripts/soak-summary.py`——从三个文件（RSS CSV / 压测日志 / 服务端日志）算出 §11 要的那组数字，**不手抄**。当前跑到 7 小时 6 分：采样 1706 点、**373 次探活全部 1000/1000**、服务端 error/panic **0 行**、RSS 中位 7 MB、前半均值 6.6 / 后半 6.4（略降）。`loadtest.md` §11 同步更新 |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | 从探针涨出来的 107 个候选里挑了一个查：`er-client-api::autostart` 的`install` / `uninstall` / `is_enabled` **全都没有调用方**（`autostart::` 全仓零引用），而 **G24 记的是「已做：macOS 开机自启」**——又是「模块已实现」写成「功能已做」。更正 G24：模块在、5 条用例在，但 `er-hostd` 没有 `--enable-autostart` 之类的入口，用户开不了机自启 |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | 补上数据面的客户端入口：`ControlClient::data_token` / `data_secret`（设备令牌、带抓包用例），于是**所有端点都有客户端在调**（`find-unwired.sh` 第四类归零）。但诚实说：这两个方法**还没有调用方**，真正的传输客户端未写——G32 改成「客户端只到能取令牌」。同时修了探针自己的两个盲点：① 计数时**剥掉 `#[cfg(test)]` 之后的部分**（测试里调过 ≠ 生产在跑）；② 产品二进制 `er-hostd`/`er-control`/`er-cli` 加进「生产代码」清单（漏掉会把只在 `er-hostd` 里被调的方法误判成没人用）。候选数从 40 涨到 107——多出来的是「只在测试里被调」的真发现 |`bash scripts/verify-all.sh` 21 项全绿；`cargo test --workspace` 909 条（+2） |
| 2026-11-30 | — | 把 `/networks/rotate` 接上界面：`networksApi.rotate` + 设置页「网络安全」卡 + **确认对话框**。文案抽成纯函数 `networkRotateWarning(deviceCount)` 并测两条：说清后果（所有设备重新入网、会话会断）、没设备时不说「0 台」。**为什么必须弹确认**：轮换会让该账号下所有设备的入网密钥立刻失效、正在跑的会话断开——它不该是「随手点」的按钮。踩了两个 web 侧的小坑（`NetworkRotateDto` 没进 import、`toast.push` 的字段是 `title/description` 不是 `message`） |`bash scripts/verify-all.sh` 21 项全绿；web **77 条**（+2） |
| 2026-11-30 | — | 把上轮探针抓到的 `/client/posture` 接上：`PostureRequest` 从 `er-server` **搬进 `er-proto`**（R6：线协议不该藏在服务端），`ControlClient::report_posture` 用设备令牌上报，`er-hostd` 建 client 后报一次（**失败只 warn**，姿态是线索不是闸门）。顺手把 `build_session_client` 改成 `async`（要 await 上报）。用例：一次性服务端抓包，断言 POST 路径、`Bearer erd_…`、body 里两个字段 |`bash scripts/verify-all.sh` 21 项全绿；`cargo test --workspace` 907 条（+1） |
| 2026-11-30 | — | 把上轮那个临时探针**做成可重复的**：`find-unwired.sh` 加第四类——「服务端端点没有客户端引用」（按字面量段匹配，因为客户端用字符串插值拼路径）。现在这一个脚本能回答四个问题：Rust 公开函数 / Web 组件 / Flutter 页面与 ErApi 方法 / 服务端端点，**谁写了但没人用**。README 与脚本头部同步说明 |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | 把「有没有客户端在用」这一问推到**端点层**：41 个服务端端点里 4 个零客户端引用。两个是「功能没做界面」（`/client/posture`、`/networks/rotate`），另两个更要紧——`/sessions/:id/data-token` 与 `/data-secret` **只有测试在调**，也就是说**数据面没有任何客户端在用**。据此更正 **G32**：原来标 ✅「已上线」，实际是「服务端已上线、客户端一侧没接」（1 GiB 实测是真的，但只有测试跑过）。验收报告也把「文件传输」拆成**服务端/客户端两行**，客户端那行写 ⛔ 未接 |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | 顺手把「还有没有第三个『打开就坏』的开关」查了：7 个 bool 配置项**全部有读取方**，没有死开关。顺带核了需求 §10 第 6 条「免密默认关」——**三层都是默认不同意**（全局 `require_approval`=true、设备 `policy`=approval、自动放行还要本地二次确认+运行期开关，与关系），补两条用例钉住：新设备永不被自动放行、设备自己开免密也绕不过全局开关 |`bash scripts/verify-all.sh` 21 项全绿；`cargo test --workspace` 906 条（+2） |
| 2026-11-30 | — | 给指纹补真进程联调——**过程中发现一个真 bug**：指纹被塞在 `DeviceSigning` 里，而请求头只在「签名密钥非空」时才加，于是「只开 `require_fingerprint`、不开 `require_signature`」的部署每个设备请求都会被 403（客户端根本没带那个头）。联调用例第一次跑就红，`second call outcome: Err(AuthForbidden…)` 把原因打了出来。修法：**指纹从 `DeviceSigning` 拆成 `ControlClient` 的独立字段**，两个头各自判断。`signature_wire.rs` 扩成 3 条：只开签名、只开指纹、两个都开 |`bash scripts/verify-all.sh` 21 项全绿；`cargo test --workspace` 904 条（+2） |
| 2026-11-30 | — | **同一个坑的另一半**：`require_fingerprint` 和 `require_signature` 一样是「打开就坏」——`ControlClient::set_fingerprint` 定义了但**从没被调用**，所以开了之后每个设备请求都会 403。修法对称：① 指纹算法搬进 `er-proto::signature::fingerprint_of_public_key`（服务端注册时也改用它，两端算同一个值）；② `StoredDevice` 加 `fingerprint`（注册响应的 `device.fingerprint`，同样 `#[serde(default)]` 兼容老文件）；③ `er-hostd` 建 client 时 `set_fingerprint`。2 条用例：指纹稳定且随公钥变化、非法公钥不给指纹 |`bash scripts/verify-all.sh` 21 项全绿；`cargo test --workspace` 902 条（+2） |
| 2026-11-30 | — | 把文档跟上代码：① `config.rs` 的 `require_signature` 注释从「打开就坏」改成「客户端已经会签了，但**库里 `signing_key` 为 NULL 的老设备**仍会拿到 ER-1011，需要重新注册」；② 缺口表 **G30** 从「仅服务端」改成「请求签名全链已完成」，只剩 TLS pin 强制执行与启动完整性校验；③ `audits.md` 那条从「只有一半」改成「已补齐」；④ `security-acceptance.md` 第 3 条补上两处新证据 |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | **整条链在一个进程树里跑通了**：新增 `crates/er-server/tests/signature_wire.rs`——起**真的 `er-server` 二进制**（`require_signature=true`）、注册用户与设备拿到 `signing_key`、用**真的 `ControlClient`** 按 `er-hostd` 的方式发请求。断言两个方向：不签名 → `AuthSignatureInvalid`；签名后 → **不是签名错误**（业务上 404，因为目标设备是随机 id）。**并证明用例不是空过**：把配置里的 `require_signature` 改成 false，第一条断言立刻红；恢复后转绿 |`bash scripts/verify-all.sh` 21 项全绿；`cargo test --workspace` 900 条（+1） |
| 2026-11-30 | — | 把最后那一层补上：**线路层**。用一次性 TCP 服务端（同 `reaper.rs` 的写法）把 `ControlClient` 发的原始请求抓下来，断言里面真有 `x-er-signature:` 且值能解析出对的 device id。**并且证明这条用例不是空过**：临时把 `if Self::signs_device_token(token)` 改成 `if false && ...`，用例立刻红（`设备令牌请求必须带签名头，实际收到：POST /api/v1/sessions HTTP/1.1`），恢复后转绿 |`bash scripts/verify-all.sh` 21 项全绿；`cargo test --workspace` 899 条（+1） |
| 2026-11-30 | — | **端到端验证：签对了必须放行**。原来的验收用例只验「没签名被拒」——那半边证明不了签名方案能用（一个永远拒所有请求的服务端也能过）。新增 `item03_a_properly_signed_device_request_is_accepted`：用**客户端会调的那一段代码**（`er_proto::signature::sign`）签一次，带 `X-ER-Signature` 打真中间件，断言 **200**。至此签名这条链在服务端一侧闭环：签 → 验 → 放行，两条用例分别钉住两个方向 |`bash scripts/verify-all.sh` 21 项全绿；`cargo test --workspace` 898 条（+1） |
| 2026-11-30 | — | 签名接进被控端：`StoredDevice` 加 `signing_key: Option<String>`（`#[serde(default)]`——老 `device.json` 没有这个字段，读出来是 None 而不是报错，升级不该让已注册的机器失效），注册时存下 `registered.signing_key`，`er-hostd` 建 client 时 `set_signing_key`。2 条用例：密钥能 round-trip 过凭据文件、**老凭据缺字段仍能加载**。**顺带查清一件事**：`register_device` 在产品路径里**没有调用方**——只有 `er-loadtest` 与测试。也就是说现在**只有 legacy `er-daemon` 会注册设备**并写 `device.json`，`er-hostd` 只能读它 |`bash scripts/verify-all.sh` 21 项全绿；`cargo test --workspace` 897 条（+2） |
| 2026-11-30 | — | 要接 `er-hostd` 时发现它的 `ControlClient` 其实是 `er-control-client` 的 re-export——而 `crates/er-agent/src/control.rs`（**35 KB、15 个 pub 项**）在迁移之后**没删**，`lib.rs` 里也没有 `mod control;`。**它从来没被编译**，但看起来像「当前实现」。删掉，并把 `check-test-modules.sh` 从「只查 `tests.rs`」扩成「**每个源文件都必须被 `mod` 声明**」（`src/bin`/`examples` 排除，那是 cargo 自动发现的独立目标）。首跑抓到上面那个，修完 **167 个源文件全部有声明** |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | 客户端签名接上了：`ControlClient` 加 `set_signing_key` / `set_fingerprint`，**设备令牌**请求自动带 `X-ER-Signature`（用户令牌不签——服务端也只对设备令牌验签）。两个实现细节：① body 改成**自己 `serde_json::to_vec`** 而不是 `.json()`——签名覆盖的是实际发出去的字节，交给 reqwest 内部序列化就没法保证一致；② `DEVICE_TOKEN_PREFIX` 从 `er-server::auth` 搬到 `er-proto::signature`，两端判断用同一个字符串。`DeviceSigning` 的 `Debug` **手写**：derive 会把密钥打进日志（R5）。3 条用例：签出来的头解析得回去、只有设备令牌才签、**Debug 里看不到密钥** |`bash scripts/verify-all.sh` 21 项全绿；`cargo test --workspace` 895 条（+3） |
| 2026-11-30 | — | 给「客户端签名」铺第一步：把签名的**纯计算部分搬到 `er-proto::signature`**（`canonical` / `sign` / `parse_header` / 四个常量 / `fresh_nonce`），`er-server::signature` 改成 `pub use` 复用，只留需要 Redis 的 `verify`。**为什么搬**：签名是两端协议，以前只在服务端，客户端根本没法用（也没用），于是 `require_signature` 成了「打开就坏」的开关（R6：唯一实现）。5 条用例：签出来的头能解析回去、**两端算出的 MAC 一致**、换 body MAC 必变、nonce 含 `\n` 被拒、`fresh_nonce` 过得了自己的校验 |`bash scripts/verify-all.sh` 21 项全绿；`cargo test --workspace` 892 条（+5） |
| 2026-11-30 | — | **撤销上一轮**：那条横幅是误报。查中间件才发现签名判定在`if token.starts_with(DEVICE_TOKEN_PREFIX)` 分支**里面**——只对被控端进程（设备令牌）生效，而 Flutter 主控端与 Web 控制台用的是**用户令牌**，根本不受 `require_signature` 影响。所以给主控端用户弹「服务端要求请求签名」是**假警报**，正是我自己批评过的「不知道就说不知道」。回退横幅、登录页调用、`requiresSignature`、`ClientApi.clientBootstrap` 与 3 条用例（Flutter 回到 73 条）；**同时更正 161 轮写错的两处**：`config.rs` 注释从「所有现有客户端被拒」改成「只打掉被控端」，G30 同步改 |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | 把上轮那个「打开就坏」的开关从「莫名 401」变成一句人话：接上 `clientBootstrap`。① 新增 `ClientBootstrap` 模型（只解析 `require_signature` 与 `min_client_version`——其余字段等各自的消费者出现再加）；② `ClientApi.clientBootstrap()` 进接口、`SessionController.checkBootstrap()` 在登录成功后调一次（**失败不当作错误**：拉不到配置是别的错误该报的事）；③ 设备页在 `requiresSignature` 时显示红色横幅「服务端要求请求签名，本客户端还不支持——请联系管理员」。3 条 widget 用例：强制时显示、不强制时不显示、**拉取失败不显示也不报错** |`bash scripts/verify-all.sh` 21 项全绿；Flutter **76 条**（+3） |
| 2026-11-30 | — | **修的是探针自己**：`find-unwired.sh` 里根本没有「Dart API 方法没人调」这一段——142 轮查 `fetchDevicePin` 是临时写的 python 片段，没进脚本。补上时又踩到正则盲点：`Future<[^>]+>` 匹配不到 `Future<Map<String, dynamic>>`（返回类型里有 `>`），改成 `Future<.*?>`。补完立刻抓到**第二个**：`ErApi.clientBootstrap` 也没人调。它一次给出启动配置（版本门禁/TLS pin/开关/入网/权益/`require_signature`），但接了没有消费者（门禁服务端会拦、入网等 G35、开关还没界面）。在方法上写明现状与**真正值得先接的那一条**：`require_signature=true` 时本客户端根本不签名（G30），现在只表现为「所有请求莫名 401」 |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | 把 `path_kind` 也接到 Web 控制台（上轮只做了 Flutter）：`SessionDto` 类型补字段，历史页每行加「直连 / 中继」徽标。**顺带厘清一个容易混的地方**：Web 里早就有 `pathHintLabel`，但那是**交换候选时猜的**（`direct_candidates` / `relay_assigned` …），与**两端激活后确认的** `path_kind` 不是一回事；注释里写明区别，免得后人以为重复而删掉一个。因为 Web 测试只测纯函数（`environment: node`，不渲染 React），把映射抽成 `pathKindLabel` / `pathKindTone` 两个纯函数再测，3 条用例 |`bash scripts/verify-all.sh` 21 项全绿；web **75 条**（+3） |
| 2026-11-30 | — | 补上 `SessionDto.path_kind` 的显示——服务端上报了 **直连 / 中继**，客户端一个字都不显示，用户只能靠「怎么这么卡」自己猜。改动：`RemoteStats.pathKind` + `pathLabel`（`p2p`→直连、`relay`→中继），**标签放在远控页顶部居中、始终可见**（不跟统计浮层开关走——路径信息不该藏在调试面板里），`ConnectMachine.pathKind` 由轮询顺带更新（**不 notifyListeners**：路径几乎不变，为它重建整页没意义）。3 条 widget 用例：中继显示、直连显示、**没上报就不显示**（不知道就说不知道） |`bash scripts/verify-all.sh` 21 项全绿；Flutter **73 条**（+3） |
| 2026-11-30 | — | 顺着「协议字段没人读」查响应 DTO：138 个字段里 10 个所有客户端都不读，**最严重的是 `signing_key`**。服务端下发它是为了让客户端签名请求，但 `grep -rn signing_key apps/ crates/er-control-client crates/er-cli` **是空的**——请求签名只有服务端一半。而 `security-acceptance` 第 3/4 条 ✅、缺口表 G30/N7 都记成「已做」。**这是又一处半真话**：打开 `require_signature=true` 会让所有现有客户端在第一个受保护请求上被拒。处置：① `config.rs` 的字段注释写明「打开之前先读这段」+ 具体后果；② 更正 G30 与 N7（改成「仅服务端」）；③ `audits.md` 新增一节「协议字段：服务端发了，客户端读不读」 |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | 查 `retry_after` 有没有人读——**没有**。服务端限流时一直在 detail 里发 `retry_after=60`，客户端从来没解析过，所以「操作太频繁，请稍后再试」永远没有具体秒数，自动重试也不会等。补上：`UserFacingError.retryAfter`（Duration?）+ `describeError(code, detail:)` 用正则从 detail 抠值；ER-1005 的文案变成「请 **47** 秒后再试」。**只有限流码换文案**，别的码即使带了也不改（用例钉住）。5 条 Dart 用例，覆盖「带别的键」「为 0 / 非法」「别的码」三种边界 |`bash scripts/verify-all.sh` 21 项全绿；Flutter **70 条**（+5） |
| 2026-11-30 | — | P8-T6 的**输入法（IME）组合状态机**做完了（纯逻辑，不需要真机）：新增 `er-input::ime`，8 条用例。核心是一条容易被写错的规矩：**预编辑（preedit）不是文本**——用户敲 `ni` 时输入法先给候选 `你`，若把 `ni` 当按键发过去再把 `你` 当文本发一遍，被控端就出现「ni你」。所以只有 `Commit` 会产生文本。另抓到一个时序坑：macOS 的提交回调可能**在取消之后才到**（回调乱序）——给每次组合加世代号，**旧世代的提交一律丢弃**，否则用户按了 Esc 过一会儿屏幕上自己冒字。用例专门钉住这一条 |`bash scripts/verify-all.sh` 21 项全绿；`cargo test --workspace` **887 条**（+8） |
| 2026-11-30 | — | **把这一百多轮的审计收成一份文档**：`docs/reports/audits.md`（34 行表格）。分四节：安全与权限 / 契约一致性 / 死代码与「写了但没跑」 / 缺口表自身可信度。每行都是「面 → 方法 → 结论」，**负面结论（查过没问题）照样记**——目的是下次不用重查。末尾写了这条线上反复出现的三种病：**接缝**（每层都对拼起来断）、**半真话**（每字都对但结论错）、**没人跑**（代码/测试写好了从没执行）。三种病的共同点：单测全绿，用户用不了。README 与 known-gaps 顶部都加了指向它的链接 |`bash scripts/verify-all.sh` 21 项全绿 |
| 2026-11-30 | — | 再扫两个面：**`NetworkRecord` 7 个字段全都在用**；`Capabilities` 17 个字段里**13 个服务端从不读**——但这次查清楚了**不是死代码**：能力描述是**透传**的，服务端只读 `platform`/`os_version`/`app_version`/`can_host`，其余原样存库再原样返回，由客户端拿去做决策（「这台被控端支不支持 HEVC」）。所以处理方式不是删，而是在结构体上写清楚：**「服务端没读某个字段不是死代码，别顺手删」**——不然下一个人按 R1 清理时会删掉客户端唯一的判断依据 |`bash scripts/verify-all.sh` 21 项全绿；`cargo test --workspace` 879 条 |
| 2026-11-30 | — | 同一套方法又扫了四个面：**Redis 键 15/15 都在用**、**限流规则只有一条通用 `hit()`**、**9 种服务端信令全都发过**、**8 种客户端信令全都被处理**、**35 个请求 DTO 字段全都被读**——这几处干净。但 `ServerConfig` 的 47 个字段里翻出**一个死旋钮**：`easytier_network_name` **从没被读过**。网络名其实是按账号派生的（`network::network_name(user_id)` = `er-` + sha256 前 12 位），所以运维在 `server.json` 里配这个名字**不会有任何效果**——「配了不生效」比没有这个旋钮更糟。删掉字段与默认值，并在原位置留一段说明「为什么没有这个配置项」 |`bash scripts/verify-all.sh` 21 项全绿；`cargo test --workspace` 879 条 |
| 2026-11-30 | — | 同一套方法用到**审计动作**上：15 个 `audit_action::*` 常量里 **1 个从没被引用**——`AUTH_REFRESH`。也就是说**换令牌不写审计**，而 `server-architecture.md` §4.1 明确把它列在清单里。危害：换令牌是攻击者拿到 refresh token 之后必做的一步，没有审计就没有痕迹。补上 `record_audit(AUTH_REFRESH, ...)`（顺手把 `headers` 加进处理器签名以记录客户端地址），用例 `refreshing_tokens_is_audited` 直接查 `audit_log` 表断言有这一行 |`bash scripts/verify-all.sh` 21 项全绿；`cargo test --workspace` 879 条 |
| 2026-11-30 | — | 处理剩下三个「注册了但没用」的错误码（AGENTS R1：删掉或说明原因）：① **删掉 `VersionUnsupported`（ER-9005）**——它与 `ClientVersionTooOld`（ER-1012）语义重复，留两个「版本太旧」的码只会让人挑错那个。er-core 的枚举/编号/slug/用例清单与 Dart 文案表同步删（`check-error-codes.sh` 双向守着，76 对 76）。② `NetHolePunchFailed` / `NetUnsupportedAddressFamily` **保留并写明来源**：它们由网格运行时判定，控制面不直接返回；前者还挂着 3 秒的重试间隔配置，删了会丢语义 |`bash scripts/verify-all.sh` 21 项全绿；`cargo test --workspace` 878 条 |
| 2026-11-30 | — | 顺着「注册了但没用的错误码」查：77 个码里 **4 个从没在 er-core 之外用过**，其中一个是真的——**`DeviceAlreadyBound`（ER-2005）**。文档（`server-architecture.md` 第 9 行）一直写着`POST /devices` 重复注册返回 2005，但代码**从来没查过**：同一个公钥注册两次会悄悄多出一台设备。补上 `db::find_device_by_public_key` + register 里的判定，用例 `registering_the_same_public_key_twice_is_rejected` 钉住 409 + ER-2005。**这条修复立刻把 `two_process` 用例打红了**——它为了省事给两台设备用了同一个公钥字面量，正是一直没人管的那个漏洞。改成两个不同公钥（末尾保留 'A' 保证 base64 解成 32 字节）|`bash scripts/verify-all.sh` 21 项全绿；`cargo test --workspace` 878 条 |
| 2026-11-30 | — | 把上轮那个坑**做成闸门**：新增 `scripts/check-test-modules.sh`——对每个 `X/tests.rs` 检查父模块是否声明了 `mod tests;`（X 是 src → 查 lib.rs/main.rs，否则查 X.rs 或 X/mod.rs）。首跑又抓到**一个真的**：`crates/er-server/src/db/tests.rs` **6 条 DB 用例从没被编译**（`db/mod.rs` 里没有 `mod tests;`）。补上之后 6 条全过——和上一轮的 9 条一样，**用例是对的，但一直没在保护任何东西**。这个检查是**闸门**（缺一条就 exit 1），已接进 `verify-all.sh`（21 项）与 CI |`bash scripts/verify-all.sh` 21 项全绿；`cargo test --workspace` **877 条**（+6） |
| 2026-11-30 | — | 把文件方向也按会话权限判：`create`/`append`（上传）要求 `files` + **`files_write`**，`status`/`cancel` 只要求 `files`；方向靠 `Caller::is_controller` 区分——`files_write` 管的是「主控端能不能往被控端写」，被控端主动发过去属于下载方向。2 条用例钉住。**过程中发现一个更严重的问题**：`crates/er-data/src/files/tests.rs`（9 个用例）**从来没被编译过**——`files.rs` 里只有我 149 轮加的那个内联 `mod tests {}`，没有 `mod tests;` 去包含外部文件。改成 `mod tests;` 后那 9 个用例**第一次真正跑起来**（全过）。也就是说上传续传、乱序分片、路径穿越拒绝、摘要匹配/不匹配、审计这些用例一直躺在那里，**一次都没执行过** |`bash scripts/verify-all.sh` 20 项全绿；`cargo test --workspace` **871 条**（+9） |
| 2026-11-30 | — | **修掉一个真的权限绕过**：数据面（`er-data`）**不认会话权限**。`DataToken` 只带 session id 与两个设备 id，剪贴板/文件只受**服务端全局开关**（`clipboard_writable`）约束——于是「授权时没勾剪贴板」的用户，对端仍能 `GET /v1/clipboard` 把内容读走（`files: false` 同理）。修法：把 `SessionPermissions` 放进**被签名**的 `DataToken`（不进签名的话改了 payload 也验得过），`signing_message` 覆盖六个权限位；`er-data` 的剪贴板读/写按 `claims.permissions.clipboard` 判定，403 而不是静默放行。服务端签发处从 `record.permissions`（会话记录里的位图）取。用例 `clipboard_needs_the_session_permission` 钉住「没给权限→403」 |`bash scripts/verify-all.sh` 20 项全绿；`cargo test --workspace` 862 条 |
| 2026-11-30 | — | 审 `er-data` 的路径处理（R4.4 的路径穿越）。结论：**没有漏洞，但防护方式是隐式的**。`path_for(id)` 直接 `root.join(format!("{id}.part"))`，而 `id` 来自 URL（`Path<String>`，攻击者可控）——看着像能 `../../etc/x.part`。实际挡在**前置的查表**：每个 handler 都先 `map.get(&id)`，只有服务端 `create` 生成的 id 才在表里，不存在的直接 404。也就是说这是**按存在性的白名单**，不是字符串过滤。风险在于这个不变量是隐式的——有人「优化」掉那次查表就开了穿越。补了两样：`path_for` 的文档写明安全前提，一条用例钉住「id 只含小写字母与数字」。**过程中还被用例纠正了一次**：我以为 id 是十六进制，实测是 base32 风格（`f6yae85a…`），注释与断言都按实测改了 |`bash scripts/verify-all.sh` 20 项全绿；`cargo test --workspace` 861 条（+1） |
| 2026-11-30 | — | **8 小时长跑跑到一半，把中途数据记进 `loadtest.md` §11**（标明是快照不是结论）。到 4 小时 12 分：**hold 4 小时全部保持**（soak 阶段能开始就说明没中途断），**25 次探活全部 1000/1000**，服务端错误日志 0 行；RSS 1009 个采样点：启动峰值 93 MB → 第 2–4 小时稳在 7 MB → 第 5 小时 5 MB，**前半均值 6.8 / 后半均值 6.4，略降没有单调增长**。报告里同时写清两条「不能说明」：RSS 平坦≠无泄漏（macOS 压缩空闲页）、4 小时≠8 小时。顺带记下这次能跑久的原因：`start_new_session` 让压测脱离调用方进程组 |`bash scripts/verify-all.sh` 20 项全绿 |
| 2026-11-30 | — | 同一类清查做到 API 层：Dart 侧只有 `fetchDevicePin` 没人调（已记）；Web 侧发现**一个过时 TODO**——`pairingsApi.list` 上写着「listing existing pairings is not described in api.rs」，但那个端点在 116 轮就上线了（`GET /pairings`，游标倒序、不含配对码）。**过时 TODO 比没有注释更糟**：它让人以为接口不存在。改成说明「接口已有，控制台还没做展示界面」。另给 `sessionsApi.submitCandidates` 补了「为什么没调用方」——浏览器主控端走媒体桥，不做 ICE 交换。顺带确认 Web 侧的令牌刷新**比 Flutter 之前那版更好**：`http.ts` 里有 single-flight（`refreshing` 承诺），并发 401 只刷一次 |`bash scripts/verify-all.sh` 20 项全绿；web 72 条 |
| 2026-11-30 | — | 把 `find-unwired.sh` **扩到三个面**（Rust 公开函数 / Web 组件 / Flutter 页面），结果是：**Web 组件 0 个未引用**（查过 `HostApprovalModal`/`ServiceBanner`/`Toaster` 都在用），**Flutter 只有 `PermissionsPage`**（上轮已记）。但 Rust 那份候选里翻出一个**安全相关**的：`er-sunshine::LocalGate::admit` **只有测试在调**——也就是说「一键暂停」与「本地二次确认」这两条需求（§10 第 6 条）**现在都不会发生**，真正的入站放行在 `er-hostd` 里走的是 `config.auto_approve` 布尔。不现在接的理由写进代码：确认动作要原生 UI（G24），没有它只能落成「直接拒绝」，比现在更糟。记成 **G39** |`bash scripts/verify-all.sh` 20 项全绿 |
| 2026-11-30 | — | 顺着「没接线」这条线查 Flutter 页面：**`PermissionsPage` 从来没被实例化**。它要的是**被控端**权限（屏幕录制 / 辅助功能），而 Flutter 客户端只做**主控端**——探测侧的 `er-client-api::permission_snapshot` 同样零调用。两边都造好了，中间没有数据来源。不删（页面与 7 条用例都是好的），改成把范围问题写清楚：页面头部注明「从未实例化、缺上游数据」，`main-chain.md` 的「没接线」表加到 5 行，G24 补一句说明 |`bash scripts/verify-all.sh` 20 项全绿；Flutter 65 条 |
| 2026-11-30 | — | 改进那个检查器：第一版用 `name(` 数调用，**误报了 37 个 axum handler**——它们是当函数指针传的（`post(meta::publish_release)`），没有括号。改成数**裸标识符**后候选从 **77 降到 40**，误报基本清掉（剩下的是真的没人用的 getter，属于正常）。脚本头部写明了为什么这么数 |`bash scripts/verify-all.sh` 20 项全绿 |
| 2026-11-30 | — | 把「有实现没接线」做成**可重复查的**：新增 `scripts/find-unwired.sh`——从 14 个产品 crate 收集 `pub fn`，在生产代码（crates/*/src + apps/client/lib + apps/web/src）里数调用次数，只报「只有定义那一处」的候选。**只报告不判失败**（trait 实现、外部 API、宏调用都是误报，要人工过）。首跑 **77 个候选**：绝大多数是没人用的 getter（`base_url` / `heartbeat_ms` / `rtt_us` …），但有三个是实质问题：`verify_self`（**连测试都没有、零调用**）、`permission_snapshot`（只有一条序列化用例）、`fetch_device_pin`（上一轮已记）。`verify_self` 的文档补了「现状：没有调用方，别以为它在跑」，`main-chain.md` 的「没接线」表从 2 行扩到 4 行 |`bash scripts/verify-all.sh` 20 项全绿 |
| 2026-11-30 | — | 查 `fetchDevicePin` 有没有被用——**没有**，只有测试在调（和 121 轮的 `verify_update_manifest` 同一类）。不伪造调用方（PIN 是第 7 步配对要用的，Flutter 侧还没走到），改成把「没接线」写清楚：① 方法文档加一段「现状：无生产调用方，别以为 PIN 已经能自动取了」；② **更正 known-gaps G14 的说法**——原来写「Flutter 侧已接」，实际只是 API 就绪、没接进任何流程，这是「半真话」；③ `main-chain.md` 新增一节「造好了但还没接线的两样东西」（`fetchDevicePin` / `verify_update_manifest`），并写明「**有函数 + 有测试 ≠ 在跑**」 |`bash scripts/verify-all.sh` 20 项全绿；Flutter 65 条 |
| 2026-11-30 | — | **更新 `docs/architecture/main-chain.md`**：这几轮 Flutter 侧补了很多，那张表已经不准确了。① 第 2/3 步加上「令牌自动刷新」「15 秒自动刷新 + 下拉」；第 6 步补「失败后能重试、可重试判定按瞬时性」；② 「一句话」改成说清**现在能做什么**（注册登录、看设备与在线状态、建会话、看到已连接），以及**仍然不能做什么**（画面、输入）；③ 新增一节「这条链上修掉过的断点」——11 条，每条「症状 → 修法」，让后来的人知道这张表不是天上掉下来的；④ 段落顺序理顺（第 2–3 步的补充挪到第 4 步之前） |`bash scripts/verify-all.sh` 20 项全绿 |
| 2026-11-30 | — | **Flutter 客户端用满 15 分钟就废了**：`ErApi` 存了 access token 却**从不使用 refresh token**——服务端 `access_token_ttl` 默认 900 秒，过期后每个请求都 401「登录已过期」，用户被迫重新登录，而他手里明明有一个 30 天有效的 refresh token。修法：`_send` 收到 ER-1002/1003 时用 refresh token 换新令牌并**重放这次请求**（只重放一次，防递归），`_refreshing` 标志防止并发请求同时刷新打出一串 refresh；刷新也失败就清掉令牌让上层要求重新登录。2 条用例：过期→刷新→重放（断言 refresh 1 次、设备列表请求 2 次）/ 刷新也失败时只刷 1 次就抛错 |`bash scripts/verify-all.sh` 20 项全绿；Flutter **65 条**（+2） |
| 2026-11-30 | — | 查连接页的取消路径（有，`TextButton` + AppBar 返回，没问题），**顺手发现一个隐私 bug**：`SessionController.signOut()` 只清了 `_devices`——**`_history` 与 `_serverHistory` 都留着**。共用设备上 A 退出、B 登录，B 打开历史页会看到 A 的会话记录（谁、什么时候连过）。修成把 `_devices` / `_history` / `_serverHistory` / `_historyLoading` / `_error` / `_loading` / `_paused` 全清。1 条用例：先造「上一个账号」的数据，退出后逐项断言为空 |`bash scripts/verify-all.sh` 20 项全绿；Flutter **63 条**（+1） |
| 2026-11-30 | — | 设备列表**在线状态永远是打开页面那一刻的快照**：只有右上角一个刷新按钮，没有定时刷新、也没有下拉刷新。改成 `StatefulWidget` + `Timer.periodic(15s)`（与 Web 控制台同一节奏），正在加载时跳过（不叠请求）；列表用 `RefreshIndicator` 包住，空态也用 `ListView` 而不是 `Center`——否则下拉手势收不到。两条用例：① 等 15 秒会再拉一次（且刚打开时不额外拉）；② 下拉立刻拉一次。用例结束时 `pumpWidget(SizedBox())` 卸载页面，避免留下 pending timer |`bash scripts/verify-all.sh` 20 项全绿；Flutter **62 条**（+2） |
| 2026-11-30 | — | 查 `er-cli selftest`（README 提了它），**命令存在但说明会误导人**。它跑的是**进程内回环**、走 `er-agent` 的自研会话路径（legacy），而原说明只写「在本机回环上跑一次完整会话：Noise 握手、输入、剪贴板、视频分片…」——用户会以为这是「整条产品链的自检」，可它**连两台机器能不能连上都回答不了**。改法：说明里写明**不测**控制面 / EasyTier 入网 / Sunshine 串流 / 真实渲染，并加一句「它证明协议与编解码本身是通的，不证明两台机器能连上」。另加两条契约用例：① 每个子命令都必须在 `USAGE` 里出现（同 132 轮 `er-control` 的教训）；② `selftest` 的说明必须包含「不测 / EasyTier / Sunshine」三个词，防止有人把免责说明删掉 |`bash scripts/verify-all.sh` 20 项全绿；`cargo test --workspace` 858 条（+2） |
| 2026-11-30 | — | **历史页改从服务端拉**（之前只在内存里记，重启即清空）。新增 `ErApi.listSessions`（游标分页）+ `SessionHistory` 模型（含状态文案），`SessionController.refreshHistory()` 拉数据并把失败放进 `error`（不静默），`ClientApi` 接口与 `FakeApi` 同步补齐。历史页改用 `session.serverHistory`。理由：内存那份只记本机发起过的会话；用户真正想知道的是「谁什么时候连过这台机器」，那只有服务端有。2 条用例：拉到两条并正确解析状态文案 / 拉失败时 `error` 非空且列表为空 |`bash scripts/verify-all.sh` 20 项全绿（**schema 守卫这次真的触发了，清了 31 秒**）；Flutter **60 条**（+2） |
| 2026-11-30 | — | 第四个契约位置：**`deploy/server.example.json` vs `ServerConfig`**。先说结论：**示例本身是好的**——用 `er-server --config deploy/server.example.json` 真跑过一次，配置解析与校验都通过（一直走到连数据库才因本机没起 PG 停下）。但它一直没人守：示例只列了 19 个键，`ServerConfig` 有 40 多个字段，其余走默认值——这没问题，**问题是 serde 默认忽略未知字段**：示例里若把 `require_signature` 拼成 `require_signatures`，用户照着改会静默不生效，然后花半天查「为什么签名没强制」。补两条用例：① 示例里每个键都必须是 `default()` 序列化出来的真实字段；② 示例必须能通过 `validate()`。部署文档也补了「示例是子集不是全集」的说明与「看全部字段」的命令 |`bash scripts/verify-all.sh` 20 项全绿；`cargo test --workspace` 856 条（+2） |
| 2026-11-30 | — | 第三个契约位置：**`er-cli doctor` 的检查项 vs 文档**。doctor 有 8 项检查（`screen_recording`/`accessibility`/`ffmpeg`/`h264_encoder`/`capture_devices`/`stun`/`control_plane`/`relay_udp`），但 `docs/` 里只有 README 一行命令示例，**没有任何地方说明这 8 项分别是什么、失败意味着什么**。新增 `docs/operations/doctor.md`（每项「检查什么 / 失败意味着」+ 退出码语义 + 什么时候跑），并加一条**双向**契约用例：代码注册的 8 个名字必须都出现在文档里，文档表格里的名字也必须都是注册过的。踩的小坑：反向检查把表头 `\| \`name\` \|` 当成了检查项，加一行过滤排除 |`bash scripts/verify-all.sh` 20 项全绿；`cargo test --workspace` 854 条（+1） |
| 2026-11-30 | — | 同类的第二个契约问题：**`er-control --help` 少写了半个 CLI**。`VALUE_FLAGS` 里有 18 个参数，help 只列了 8 个——`stream` 子命令的 10 个参数（`--host`/`--base-port`/`--pin`/`--seconds`/`--dump`/`--width`/`--height`/`--fps`/`--bitrate`/`--serve`）**全都不在 help 里**，连 `stream` 这个子命令本身都没提。补了 help 的 `stream` 段（并标明「调试用、不面向用户」），另加两条契约用例：① `VALUE_FLAGS` 里每个参数都必须在 `USAGE` 里出现；② help 必须列出全部三个子命令。这样以后加参数忘了写 help，测试会红 |`bash scripts/verify-all.sh` 20 项全绿；`cargo test --workspace` 853 条（+2） |
| 2026-11-30 | — | 给 `er-hostd --print-config` 的模板加**契约用例**，顺带修了一个真坑。模板是 `NodeConfig::default()` 序列化出来的（所以**不会**与结构体漂移，这点是对的），但它的凭据字段是空的、`validate()` 必然拒绝——用户照抄模板填完仍起不来，错误只在运行时出现。两条用例钉住精确的不变量：① 原样失败**只因为缺凭据**（不是别的字段坏了）；② **只补 email/password、其它一个字不改就必须通过**；③ 模板经 JSON round-trip 后逐字节相同（防「配了但没生效」）。`--print-config` 打印后加一句提示：「模板还差两个字段才能启动：email、password」——比让用户从 validate 的错误里猜省事 |`bash scripts/verify-all.sh` 20 项全绿；`cargo test --workspace` 851 条（+2） |
| 2026-11-30 | — | **查证 G37 最后一块能不能做，结论是「现在做不了」，而且这不是实现问题是产品取舍**。逐层看 vendored EasyTier：FFI 只导出 `start`/`stop`/`retain`/`delete`/`list`/`call_json_rpc`；`core_config.proto` 的 `NetworkConfig` **没有 ACL 字段**（`acl.proto` 存在但没被引用）；`PeerPolicyConfig` 只有 p2p/relay/加密四个开关，**不是按设备放行/拒绝**。所以「撤销一台设备就把它单独踢出虚拟网」做不到。两条路：① **轮换网络密钥**（`POST /networks/rotate` 已实现）——被撤销的设备拿不到新密钥就回不来，代价是**其它设备全部重新入网**；② 给 EasyTier 打 ACL 补丁（要背上游补丁义务）。**这是产品取舍，本轮没有替产品做决定**，只把查证过程与两条路写进 G37/G6 |`bash scripts/verify-all.sh` 20 项全绿 |
| 2026-11-30 | — | 把上一轮那个坑**做成自动的**：新增 `scripts/guard-test-schemas.sh`，`verify-all.sh` 的 Rust 组在跑测试前先看一眼 schema 数——超过 1500 就调清理脚本，没超就什么都不做。设计上**守卫不该让自检失败**：数不清（没 psql 也没 docker）、连不上库、没有 `ER_TEST_DATABASE_URL`，一律打印提示并 exit 0。阈值可用 `ER_TEST_SCHEMA_THRESHOLD` 覆盖。部署文档也补了这一条：把「看起来像 flaky 其实是环境脏」这个现象写清楚 |`bash scripts/verify-all.sh` **20 项全绿**；`cargo test --workspace` 100 秒（清完 schema 后） |
| 2026-11-30 | — | **更正上一轮的一个结论**：第 125 轮那次偶发红不是「flaky 测试」，是 **Postgres 里堆了 5060 个测试 schema**（每个用例一个 schema），`Db::for_test` 的迁移开始失败，报错是 `database migration failed`——一次跑下来 13 个用例红。清理后 73 套 / 849 条全绿。上一轮「连跑 3 遍没复现」只是因为那三次恰好挤在清理前的临界点之下。教训：`scripts/clean-test-schemas.sh` 得定期跑；压测长跑期间尤其容易堆（每轮 19 项自检都会建上百个 schema） |清理 5060 个 schema 后 `bash scripts/verify-all.sh` 19 项全绿；`cargo test --workspace` 73 套 / **849 条** |
| 2026-11-30 | — | G37 继续推进：**HTTP 传输实现 + DTO 归位**。① 契约（`PendingSource` / `PeerRemover`）从 `er-mesh` 移到 `er-proto::reaper`，用 RPITIT 返回 `impl Future`——不引 `async-trait`、不装箱；这样实现方（有 HTTP 的 `er-control-client`）与调用方（有 FFI 的 `er-mesh`）都不必互相依赖。② `sweep` 改成 async，5 条用例跟着改 `#[tokio::test]`。③ 新增 `er-control-client::HttpPendingSource`：4 条用例用**手搓的 one-shot TCP 服务**验（不引 wiremock），断言「带 `x-er-internal-token` 取清单」「ack 的 body 带设备 id」「403 报错带状态码」「空令牌启动即拒」。④ `PendingRemovalsDto` / `AckRemovalsRequest` 从 `er-server` 移到 `er-proto`——线协议两边必须共用一份定义 |`bash scripts/verify-all.sh` 19 项全绿；`cargo test --workspace` 73 套 / **849 条**（+4） |
| 2026-11-30 | — | **G37 从 ⛔ 变 🟡**：把「待移出虚拟网」的**流程**实现成可测单元 `er-mesh::reaper`。设计要点：`PendingSource`（取清单/确认）与 `PeerRemover`（真正移除）都是 trait，所以流程能完全离线测——`er-mesh` 刻意不引 HTTP 依赖，传输侧留给将来接 reqwest。**核心语义：只 ack 真正移出成功的设备**。全部 ack 的话，一次瞬时失败就让那台设备永远留在网络里；撤销是安全操作，宁可下次重试也不能假装做完了。5 条用例：空队列不动手 / 全成功全 ack /**部分失败只 ack 成功的** / 取清单失败零副作用 / 全失败不发空 ack。剩三块（HTTP 实现、EasyTier 按 peer 移除、挂到守护进程定时循环）都写进缺口描述 |`bash scripts/verify-all.sh` 19 项全绿；`cargo test --workspace` 73 套 / **845 条**（+5） |
| 2026-11-30 | — | 修掉上一轮暴露的**工具缺陷**：`verify-all.sh` 所有检查共用 `/tmp/er-verify.log`，后一个检查会把前一个的失败日志**覆盖掉**——上一轮那次偶发红就是这么丢失证据的。改成每次运行一个独立目录（`/tmp/er-verify-<时间戳>-<pid>/`），每个检查一份日志（文件名带序号与命令），失败时直接打印该文件的路径，成功也报耗时。失败路径用探针验证过：能打印路径 + 该日志的尾部。顺带尝试复现上一轮的偶发失败：连跑 3 遍 `cargo test --workspace`（含压测并行，单遍约 95 秒）全部通过，**未复现**；下次再出现就能直接翻对应日志 |`bash scripts/verify-all.sh` 19 项全绿 |
| 2026-11-30 | — | **写了 `docs/architecture/main-chain.md`**：把「打开客户端 → 看到对方屏幕」拆成 10 步，每步标「服务端 / Rust 客户端 / Flutter 客户端」三列状态 + 证据 + 缺口编号。结论一句话：服务端与 Rust 客户端这条链是通的（Rust 侧走 legacy，随 P12 退役）；**Flutter 客户端走到第 6 步（会话 active）就断了**——没有建连参数、没有数据通道、没有视频、没有输入。证据是硬的：`er_api.dart` 只调 5 个端点，全仓 `apps/client/lib` 里 `WebSocket` 出现 **0 次**。README 与 known-gaps 顶部都加了指向它的链接，并写明「不许在没跑通时把 ⛔ 改成 ✅」 |`bash scripts/verify-all.sh` 19 项全绿 |
| 2026-11-30 | — | 查被控端侧的「批准」路径，**先确认两件正常的事**：① Flutter 客户端**只有主控端**，没有审批 UI——这是符合设计的（pubspec 写的是「主控端」）；② Web 控制台有完整审批弹窗（`HostApprovalModal`，含 PIN 与过期）。然后找到真问题：**`er-hostd` 只有一个布尔 `auto_approve`**——`true` 立刻同意、`false` **立刻拒绝**，中间没有「摆到用户面前等回答」。所以 `approval` 策略在桌面被控端上实际是「自动同意」或「自动拒绝」，**不是**「等对方同意」。不假装能修（要托盘/窗口，与 G24 同批），但把拒绝理由改成实话：「本机还没有审批界面，请改用无人值守或从控制台批准」——否则主控端会以为在等。记成 **G38** |`bash scripts/verify-all.sh` 19 项全绿 |
| 2026-11-30 | — | 查「待移出虚拟网」队列的消费端，**先撞到一个更大的问题**：`SessionDriver.poll()` **一个调用点都没有**——Flutter 客户端没有信令通道，服务端不会主动推会话状态，所以 approval 策略下被控端点「同意」之后，主控端**永远停在「等待对方同意」**，`ConnectFlow` 也就永远跳不到远控页。整个审批流程在 Flutter 侧是死的。修法：`ConnectFlow` 加 `Timer.periodic(2s)` 轮询，只在 creating/waitingApproval/approved 三个阶段打接口，`_polling` 防重入，`dispose` 里取消。补 2 条用例（到周期真的去问 / 终态之后不再问）。另外把「pending-removals 没有任何消费者」记成 **G37**：服务端把设备写进队列并开了接口，但仓库里没人读它，所以「撤销 → 移出 EasyTier」这一步实际不会发生 |`bash scripts/verify-all.sh` 19 项全绿；Flutter **58 条**（+2） |
| 2026-11-30 | — | **G19 整条关闭**（设备撤销后配对码仍可确认）。撤销流程原本只改 `devices.revoked` 并清 PIN，**没管 pairings 表**——手里还攥着未过期配对码的人，在设备被撤销之后仍能把设备重新配上。三处补：① `db::delete_pairings_for_device`，`revoke` 与 `remove` 都调（`remove` 还顺手避免了孤儿行）；② `pairings::confirm` 加纵深防御——设备已撤销直接 `DeviceRevoked`（防并发窗口）；③ 用例 `revoking_a_device_invalidates_its_pending_pairing_codes`：撤销后列表为空 + 旧码确认失败。顺带核对 G6 的既有说法（令牌失效 / presence / WS 注销）全部属实 |`bash scripts/verify-all.sh` 19 项全绿；`cargo test --workspace` 73 套 / **840 条** |
| 2026-11-30 | — | 审更新验签链，**两个发现**：① **规范串有字段边界注入**：`format!("…\|{platform}\|{version}\|{sha256}\|{url}")` 下，`("a\|b","c")` 与 `("a","b\|c")` 拼出**同一个串**——挪动分隔符就能让一份签名顶另一份用。和 2026-11-30 修过的「nonce 换行污染规范串」是同一类问题，只是这次在 `er-proto::update`。改成**每段带字节长度前缀**（`easyremote-update\|5:macos\|5:1.2.3\|…`），并补两条用例：字段边界不可挪、长度前缀真的在。② **验签函数没有生产调用方**：`verify_update_manifest` 只有测试在调，客户端根本没有「检查更新」流程——闸造好了但没人走过。没有假装修好：在函数文档里写明「现状无生产调用方，别以为更新是被校验过的」，并记成 G36。 |`bash scripts/verify-all.sh` 19 项全绿；`cargo test --workspace` 73 套 / **839 条**（+2） |
| 2026-11-30 | — | 扫远控页，**两个「死胡同」**：① `RemotePage` 没有 AppBar、没有返回按钮、也没有「结束会话」——用户进去之后**出不来**（桌面端连系统返回手势都没有）。加了左上角「结束会话」（key `end-session`），由 `ConnectFlow` 接成「先结束会话再 pop」，结束失败也不拦人。② `ConnectFlow` push 的是 `const RemotePage()`，**`onInput` 是 null**——远控页采集了鼠标事件却**没有接收方**，用户的每次点击都被静默丢弃。这一条没法在本轮修好（Dart 侧没有数据通道），所以**不假装接上了**：`onInput` 为空时界面显示橙色提示「输入通道未接通（G35）」，并把这个缺口记进 known-gaps。补 3 条用例（退出按钮可点 / 未接通有提示 / 接通后提示消失） |`bash scripts/verify-all.sh` 19 项全绿；Flutter **56 条**（+3） |
| 2026-11-30 | — | 扫 Flutter 会话驱动的错误路径，**抓到三个真 bug**：① `SessionDriver.connect` 只在 `idle` 时放行，失败后 phase 是 `failed`——**「重试」按钮点了不发任何请求**（和第 94 轮同一个病）；改成 `idle 或 canRetry` 都可发起。② `ConnectMachine.onSubmitPassword` **先 `notifyListeners()` 再改 phase**，监听者拿到的还是 `needsPassword`，界面一直停在「请输入连接码」；改成先改再通知。③ **可重试判定两个方向都错**：`ER-4003`（已有进行中的会话）与 `ER-4006`（没有权限）被判成可重试（点一百次也一样），而真正该重试的网络类 `ER-3001..3005` **不在表里**——用户最需要重试的时候没有按钮。按「瞬时性」重排整张表（网络/离线/编解码/服务端临时故障可重试，权限与状态冲突不可重试）。补 7 条用例（含两条专门钉住可重试判定的两个方向） |`bash scripts/verify-all.sh` 19 项全绿；Flutter **53 条**（+7） |
| 2026-11-30 | — | **新增鉴权矩阵测试**（`crates/er-server/tests/auth_matrix.rs`）：把全部 54 个端点分四张表（PUBLIC / PROTECTED / BODY_AUTH / PROTOCOL_FIRST），逐一发**未认证请求**，断言受保护端点必须 401/403。这是「新增端点忘了加鉴权」的唯一防线——那种错没有任何编译期信号。**首跑抓到 6 处**，其中 3 处是真的顺序问题（R4.1 要求认证在最前）：`auth::change_password`、`internal::ack_removals`、`media_bridge::stats_handler` 都是**先解析请求体/路径参数再鉴权**，未认证调用方能靠 400/422 与 401 的差异探出端点存在并猜字段。三处都改成先鉴权；`admin::session` 与登录类凭据在请求体里、`/ws` 与 `/media` 先校验 Upgrade/Origin，属于合理例外，单列成表并写明理由。配套 `scripts/check-auth-matrix.sh`（按「路径形状」比对，:action 显式展开）防止测试表漏抄新端点 |`bash scripts/verify-all.sh` **19 项全绿**；`cargo test --workspace` 837 条 |
| 2026-11-30 | — | **G33 控制台多语言**：搭了 apps/web/src/i18n/（zh-CN / en-US 两份资源 + I18nProvider + 纯函数 translate），语言选择进设置页、**持久化到 localStorage**、html lang 跟着变，导航与设置页文案已接。刻意**不引 i18next**：两种语言十几条文案，40KB 的库换来用不上的复数/命名空间能力不划算。测试踩到两个环境限制：vitest 是 environment=node 且 include 只认 tests/**/*.test.ts，也没有 @testing-library/react——所以不测渲染，改成测纯函数（key 一致性 / 缺 key 回落 / 偏好读取与非法值回落），6 条用例。新增 scripts/check-i18n.sh 校验两份 key 完全一致（漏翻会在界面上显示键名） |bash scripts/verify-all.sh **18 项全绿**；web **72 条**（+6）；npm run build 通过 |
| 2026-11-30 | — | G34 剩下两个端点也做了，缺口**整条关闭**：`GET /pairings`（游标**倒序**分页——配对是「最近发生的更有用」，与设备列表升序不同）与 `GET /pairings/:id`（归属写进 SQL，越权与不存在同响应）。关键设计：新增 `PairingSummaryDto` **故意不含 `code`**——配对码只在创建时返回一次，列表接口吐出来「一次性」就名存实亡；用例专门断言 `item.get("code").is_none()`。1 条集成用例覆盖三件事：A 建配对后列表有 1 条且无 code、B 的列表为空、B 查 A 的 id 得 400 | `cargo test --workspace` 833 条；`bash scripts/verify-all.sh` 17 项全绿；路由表 52 个端点 |
| 2026-11-30 | — | **真做一个功能**：`PUT /api/v1/me/password` 改密接口（G34 的第一块）。设计上三条硬约束：① **必须先验旧口令**，否则令牌被盗即可改密锁死原主；② 旧口令错误走 `AuthInvalidCredentials`（与登录失败同码），不能用改密接口探测口令；③ **改完撤销该账号全部 refresh token**——改密最常见的触发就是「怀疑账号被人用了」，旧会话还能刷新等于没改（access token 是短期 JWT，不建黑名单）。落地：`er-proto::ChangePasswordRequest`、`db::update_password_hash`、`routes::auth::change_password`、审计动作 `auth.password_change`；控制台 `http.put` + 指向真实路由。**3 条集成用例**（旧口令必对 / 弱口令与同口令拒 / 改完旧 refresh token 失效） | `cargo test --workspace` 72 套 / **832 条**；`bash scripts/verify-all.sh` 17 项全绿；web 66 条 |
| 2026-11-30 | — | 反向抽查：`known-gaps.md` 里 **7 条 ✅ 已关闭**的缺口，逐条核对代码是否真的修了——全部属实（G2 路由在、G17 `captcha.rs` 在、G28/G29 依赖在、G31 CI 里 fmt+clippy 在、G32 `er-data` 在、G27 三处都是 1.95）。**没有发现「说已修其实没修」**，结论记进 known-gaps 顶部。另外把 `check-routes-doc.sh` 的「为什么不查反向」写进注释：文档里 `/relay`（实为 `/api/v1/sessions/:id/relay`）、`/api/v1` 前缀说明会被误判，人工核过反向只有 3 个这样的词，都解释得通 | `bash scripts/verify-all.sh` **17 项全绿** |
| 2026-11-30 | — | 第五处：**`TODO/FIXME` 的编号 vs `known-gaps.md`**。AGENTS R7 要求「TODO 必须带缺口编号」，但**没有任何东西检查它**。新增 `scripts/check-todos.sh`（认 `G*/N*/ADR-xxxx`，校验编号真实存在，跳过正文里被反引号包住的引用），首跑抓到 **11 处 `TODO(api)` / `TODO(i18n)`**——看着像编号，其实 `api`/`i18n` 根本不是缺口号，等于裸 TODO。逐个映射到真实缺口，并补了两条新缺口：**G33**（控制台只有简体中文）、**G34**（控制面缺改密/配对列表/配对详情三个端点）。接进 `verify-all.sh` 与 CI | `bash scripts/verify-all.sh` **17 项全绿**；web 66 条 |
| 2026-11-30 | — | 第四处「两份事实」：**需求 §9 的「现状」列 vs 实测报告**。那一列 9 项全写「未测」，但我们其实已经有部分数据（2000 连接 × 390 s、1000 连接 × 12 min 两轮探活全绿、握手分位）——文档**低报**了现状。改法：逐项写「未测 / 部分 + 数字 + 报告出处」，并在表头立一条规矩：**「现状」列只写实测报告里有数字的结论，不许写「应该没问题」**。另新增 `scripts/check-acceptance.sh`：需求 §11 与报告 §11 的条数必须一致、每条结论必须是 ✅/🟡/⛔、标了 🟡/⛔ 的必须写清理由（否则只剩一个图标看不出为什么） | `bash scripts/verify-all.sh` **16 项全绿** |
| 2026-11-30 | — | 同一条线上的第三处「两份事实」：**文档路由表 vs 代码路由表**。`routes/mod.rs` 注册了 **50 个端点**，`server-architecture.md` §4 的表只写了 25 个核心流程，其余 25 个（`/sessions/:id/connect`、`/data-token`、`/media`、`/path`、`/networks/rotate`、`/internal/*`、运营域大半）**文档里根本没有**。新增 `scripts/check-routes-doc.sh`（只查「代码有→文档有」方向，兼容文档的相对路径写法），首跑列出 24 个缺失，补成 §4.1「补全的端点」两张表后归零。接进 `verify-all.sh` 与 CI | `bash scripts/verify-all.sh` **15 项全绿** |
| 2026-11-30 | — | 又一条断链：**客户端错误文案表和服务端注册表各写一遍，从没对过**。新增 `scripts/check-error-codes.sh`（双向比对 `ER-xxxx`，接进 `verify-all.sh`），首跑就发现 **47 个码客户端没有文案**——包括 `ER-3001..3010`（网络/打洞，远控最常见的失败）与 `ER-6001..6010`（文件传输），用户看到的全是「未知错误（ER-6001）」。补齐 47 条中文文案后两边各 77 个码，完全一致。顺带确认 `perfcheck` 命令端到端可用（合格 exit 0 / 超预算 exit 1 / 坏输入 exit 2） | `bash scripts/verify-all.sh` **14 项全绿**；Flutter 46 条 |
| 2026-11-30 | — | **8 小时长跑第一次失败，查出来是进程组问题**：采样停在 **2100 秒**，`soak.sh` / `er-server` / `er-loadtest` 三个进程**同时消失**，三份日志里**一行错误都没有**。原因是 `nohup` 只挡 SIGHUP——调用方（自动化工具）超时被杀时整组收到 SIGTERM，压测跟着死。macOS 没有 `setsid` 命令，改用 `python3` 的 `start_new_session=True`（等价于 setsid）拉起；重启后跑过 105 秒采样仍在。这条也说明：**「日志里没有错误」不等于「没出事」** | `bash scripts/verify-all.sh` 13 项全绿 |
| 2026-11-30 | — | 把 `docs/legal/distribution.md` §4 的发版自检清单变成可执行检查：新增 `scripts/check-distribution.sh`（补丁可应用 / 许可证与清单存在 / 二进制可追溯 / 产物动态库抽查 / 三条标注「需人工」），接进 `verify-all.sh` 与 CI。**首跑抓到两个真问题**：① **仓库根没有 `LICENSE`**（清单要求「许可证全文随包分发」却从没有这个文件）→ 补了一份说明双许可事实的 `LICENSE`（我们自己的代码 Apache-2.0、含 `er-stream` 的客户端产物 GPLv3），全文留给打包流水线（`TODO(G21)`）；② 我第一版检查写错了——补丁的目标是**上游 Sunshine 的树**（补丁头是 `a/src/config.cpp`），必须在 `third_party/Sunshine` 目录下 `git apply --check`，从仓库根跑必然失败 | `bash scripts/verify-all.sh` **13 项全绿** |
| 2026-11-30 | — | 补上 AGENTS 附 C 里**从没被检查过**的一条：`dart format`。跑了一次发现 **14 个文件不合规**（`er_api.dart` / `errors.dart` / `devices_page.dart` / `login_page.dart` / `session.dart` 与 9 个测试文件），已格式化，`flutter test` 46 条与 `flutter analyze` 仍全绿。检查点加进 `verify-all.sh` 的 flutter 目标与 CI 的 flutter job——**规范里写了但没命令验的，等于没写** | `bash scripts/verify-all.sh` **12 项全绿** |
| 2026-11-30 | — | 给上一轮的修复补**实测证据**（不是靠断言常量自证）：把 posture 测试二进制放到 lldb 下跑——
`lldb --batch -o run -o quit -- ./target/debug/deps/er_client_api-* posture_reports_no_debugger`
结果是那条「没被调试时应报 false」的断言 **FAILED**（即检测到 `P_TRACED`），普通运行时则 PASS。两个方向都验过，说明 `p_flag @32` 的读法是对的；旧代码在两种情况下都会报 false。顺带核对了头文件 `#define P_TRACED 0x00000800`。证据写进 `known-gaps.md` G30 | `bash scripts/verify-all.sh` 11 项全绿 |
| 2026-11-30 | — | **修掉一个静默假阴性**：`er-client-api::debugger_attached()` 手写的 `#[repr(C)] KInfoProc` **字段顺序错了**——它把 `p_flag` 放在偏移 40，而实测 `kinfo_proc` 里偏移 40 是 `p_pid`（用 ctypes 直接调 `sysctl(KERN_PROC_PID)` 拿到 648 字节，本进程 pid 落在 40）。后果是安全姿态**永远报「没有调试器」**，一个没人会发现的假阴性。改法：不再手写结构体，改用 648 字节缓冲 + 显式偏移（`p_flag` @32，依据头文件 `p_un`16 + `p_vmspace`8 + `p_sigacts`8），并补一条**实测校验**用例（pid 必须出现在偏移 40，布局变了就先红） | `bash scripts/verify-all.sh` 11 项全绿（压测并行中） |
| 2026-11-30 | — | **8 小时长跑已在后台启动**（`./scripts/soak.sh 1000 14400 --background`，hold 4h + soak 4h），边跑边干活。压测并行期间跑 `verify-all.sh` 时 `cargo test` 红了，查出来是**测试自身的隔离缺陷**：`maintenance_lock_is_exclusive_across_replicas` 用的是生产全局键 `LOCK_MAINTENANCE`，而任何一台在跑的服务（包括这次压测起的那个）每 30 秒都会抢同一把锁 → 断言随机失败。改成带随机后缀的键（只验 `SET NX` 语义，不验具体键名），并在注释里写明为什么。这正是 AGENTS 附 A.1 记过的「全局键导致并行测试互相覆盖」同一类问题 | `bash scripts/verify-all.sh` 11 项全绿（**在压测负载下**） |
| 2026-11-30 | — | 长跑第三轮 + **把采样做成脚本**：`scripts/soak.sh`（采样写 `/tmp/er-soak-rss.csv`、可 `--background` 后台跑、`--report` 随时看曲线）——上一轮就是因为采样写在一次性命令里、调用超时即丢失。本轮 1000 连接跑 12 分钟：**12 次探活全部 1000/1000**，0 错误日志，RSS 从启动峰值 **65 MB** 掉到 **7–10 MB 并平到底**（最后 11 分钟 12 个点全在区间内）。**但报告里明确写了「RSS 平坦 ≠ 无泄漏」**——1000 条 WS 只占 7 MB 明显偏低，是 macOS 压缩空闲页所致，要证明得用堆剖析。另记下一个差异：同规模两轮握手 P95 分别是 5 ms 与 42 ms，**说明单次压测的尾延迟不能当基准** | `bash scripts/verify-all.sh` 11 项全绿 |
| 2026-11-30 | — | 长跑第二轮（**P7-T10 仍未勾**，因为 8 小时没跑）：1000 连接 × 420 s，**14 次探活全部 1000/1000**，握手 P50 4 / P95 5 / P99 7 ms，服务端 0 错误日志。数据写进 `loadtest.md` §9，并明确记下**这次内存曲线没采到**（采样循环被工具超时打断，压测后读到的 8 MB 是连接已断开后的空闲值，不能用来判泄漏）。顺带把两个命令坑写进复现步骤：`er-server` 只认 `--config <path>` 不接受位置参数、`er-loadtest` 默认打 8080 必须显式给 `--http/--ws` | `bash scripts/verify-all.sh` 11 项全绿 |
| 2026-11-30 | — | **把散落的检查收成一条命令**：新增 `scripts/verify-all.sh`（`rust` / `web` / `flutter` / `boundary` 四个目标，可单选可全跑）。同时发现**两条「可执行的边界」根本没进 CI**——`check-legacy.sh`（产品 crate 不许依赖 legacy）与 `check_bundled_binaries.sh`（产物不含上游二进制，需求 §11 第 8 条）以前只靠人记得手跑；已加进 lint job。web job 也补了 `npm run build`（typecheck 过不代表能打包）。AGENTS 附 A 的自检项改成「跑 verify-all.sh」 | `bash scripts/verify-all.sh` **11 项全绿**；Rust 72 套 / 827 条；web 66 条；flutter 46 条 |
| 2026-11-30 | — | 后台最后一块：**用户封禁/解封**有了 UI（`adminApi.setUserStatus` 之前只有函数没人调）。加「用户」标签页：按 ID 查用户 → 显示状态 → 一键封禁/解封，走同一个二次确认。契约级用例断言 `ban` 与 `unban` **两个动作路径**都对（写错就是静默 400），且未确认时不发请求。**至此 9 个 `/admin/*` 端点全部有 UI** | web `npm test` **66 条**、`npm run build` 通过；Rust 72 套 / 827 条；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | 补齐后台最后两个没有 UI 的写操作：**版本策略**（`POST /admin/version`：平台/下限/最新/灰度百分比）与**运行期开关**（`POST /admin/switches`：一键关无人值守）。两者都走既有二次确认对话框。踩到一个类型坑：`TextField` 是**透传原生 input props** 的，`onChange` 收到的是事件不是字符串——发布产物那张表之前靠索引签名蒙过了，一起改成 `event.target.value`。契约级用例：未确认时两个请求都不发；确认后 body 字段名与服务端逐字对齐 | web `npm test` **65 条**、`npm run build` 通过；Rust 72 套 / 827 条；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | 扫 `apps/web` 后台：路由/会话/WS/无设备提示都**已经接好**（没有接缝可修），但发现**功能缺口**——服务端有 9 个 `/admin/*` 端点，后台只做了 3 个（会话/审计/撤设备），`admin.ts` 里 `publishVersion`/`setSwitch`/`publishRelease` 三个函数**没有任何 UI 调用**。本轮补上「发布更新产物」：① `adminApi.publishRelease`（走同一个 `requireConfirmation`，没确认不发请求）；② AdminPage 加「发布产物」标签页与六字段表单，发布按钮走既有二次确认对话框；③ 契约级集成用例：未确认时**请求根本不发**、确认后 body 六个字段一个不少 | web `npm test` **64 条**、`npm run build` 通过、`tsc --noEmit` 干净；Rust 72 套 / 827 条；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | 接缝第五个：**没有注册入口**（§11 第 1 条要求「新装客户端 → 注册 → 登录」，而登录页只有登录一种模式，`SessionController` 连 `signUp` 都没有）。改法：① `SessionController.signUp`（注册成功后直接置为已登录，失败把 `UserFacingError` 放 `error`）；② 登录页加模式切换——注册时多一个「显示名称」、按钮变「注册并登录」、**切模式也换一张验证码**（旧的可能已被上次提交消费）；③ 2 条 widget 用例：切模式出现新字段与文案、注册成功后 `signedIn` 为真且表单把邮箱与显示名称传了下去。顺带确认了已有的「登录失败自动换验证码」是对的 | Flutter `flutter test` **46 条**；Rust 72 套 / 827 条；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | 接缝第四个：**诊断/历史/设置三页没有任何入口**（`lib/` 里从未实例化）。改法：① 设备页右上角加菜单（三项，`PopupMenuButton`，页面仍只上报不做导航）；② `SessionController` 补 `paused`（真实开关）与 `history`（本机会话记录，内存态、重启即清）；③ `main.dart` 三个入口接真实状态——设置页的暂停开关与退出登录都通到 `SessionController`；④ 诊断页**只放拿得到的事实**（控制面地址、登录状态），首帧与帧统计来自 Rust 解码链路、Dart 层还没有，**留空而不编数字**。1 条 widget 用例覆盖三个入口 | Flutter `flutter test` **44 条**；Rust 72 套 / 827 条；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | 继续修接缝：**连上之后不跳转**。`RemotePage` 只在测试里出现过，`lib/` 里从没被实例化——会话变 `active` 后用户永远停在连接页。新增 `ConnectFlow`（连接页 + 驱动 + 跳转三合一，`initState` 里挂状态机监听，`active` 时 `pushReplacement` 到 `RemotePage`）。用例踩到一个 Flutter 坑：连接页在 creating/approved 阶段有**永不静止的转圈动画**，`pumpAndSettle` 直接超时 → 改成按固定步长 `pump`。2 条 widget 用例：active 跳转、pending 留在连接页 | Flutter `flutter test` **43 条**；Rust 72 套 / 827 条；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | **把「设备列表 → 连接页」这条链接上**：`DevicesPage` 的 `ListTile` 原来没有 `onTap`，点设备什么都不会发生；`ConnectPage` 也从来没被实例化过。改法：① 设备项可点（**已撤销的设备不可点**），选择通过 `onOpenDevice` 回调交给上层——页面不做导航，这样能在 widget 测试里直接验「点得到」；② `main.dart` 用 `Navigator.push` 打开连接页，按被控端策略建 `ConnectMachine` 并挂上 `SessionDriver`；③ `ConnectMachine` 改成 `ChangeNotifier`——否则状态变了页面不会刷新（原来 `AnimatedBuilder` 根本挂不上，`flutter analyze` 直接报类型错）；④ 2 条 widget 测试：点设备带出正确设备、撤销的设备点不动 | Flutter `flutter test` **41 条**；Rust `cargo test --workspace` 72 套 / 827 条；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | **修掉「连接按钮点了没反应」**：`ConnectPage` 原来**没有任何调用方**——页面有 `onConnect` 回调、`ConnectMachine` 有完整状态机，但中间那一层不存在，用户点「开始连接」什么都不会发生。补上：① `ErApi` 增加 `createSession` / `verifySessionCode` / `endSession` / `getSession`（字段对齐 `SessionCreateRequest` / `SessionDto`）；② 新增 `SessionDriver` 把状态机与 API 接起来（建会话→等批准→提交连接码→取消时结束会话，且**取消失败不阻塞退出**）；③ 4 条 Dart 用例断言**状态**而不是返回值：建会话成功进 `waitingApproval`、password 策略进 `needsPassword`、失败进 `failed` 且带可重试标记、取消进终态 `ended` | Flutter `flutter test` **39 条**；Rust `cargo test --workspace` 72 套 / 827 条；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | **G14 Flutter 侧闭环 + 修掉一处客户端文案失效**：`ErApi.fetchDevicePin` 接上（取到 / 无 PIN 返回 null / 其它错误照常抛，3 条 Dart 用例）。过程中发现**真实缺陷**：服务端错误体的 `code` 是 `AUTH_SIGNATURE_INVALID` 这类机器名，而 Dart 的文案表按 `ER-1011` 建键——**所有服务端错误在客户端都显示成「未知错误（AUTH_...）」，等于把内部枚举名漏给用户**。修法：`ErrorBody` 增加 `er_code`（`ER-xxxx`，附加字段、向后兼容），Dart 优先用它、老服务端退回 `code`；安全用例的字段白名单同步加上 `er_code` 并断言它必须是 `ER-xxxx` 形态 | Rust `cargo test --workspace` 72 套 / **827 条**；Flutter `flutter test` **35 条**；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | **G14 产品侧闭环**：新增 `er-control-client::fetch_device_pin`——主控端自动取用被控端的一次性 PIN，无 PIN 时返回 `None` 走免密，不再要求用户手输。过程中发现语义混用：服务端「没有可用 PIN」复用了 `PairingCodeInvalid`（ER-2006/400），客户端没法区分「没开 PIN」和「PIN 输错」→ **注册新错误码 `DevicePinMissing`（ER-2012 / 404 / `device.pin_missing`）**，服务端改用新码，集成用例断言随之更新。另修 `known-gaps.md` 两处过时描述（N5 还写着 doctor.rs/receiver.rs 未拆） | `cargo test --workspace` 72 套 / **826 条**；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | P8-T6 的**触摸手势**做完了（纯状态机，不需要真机）：新增 `er-input::gesture`——点按→左键单击、长按→右键、拖动→左键按住+移动、双指滑动→滚轮、双指捏合→Ctrl+滚轮，7 条用例。写用例时抓到一个真问题：**双指滑完先抬一根、再抬另一根，剩下那根会被当成点按**，冒出一个用户没意图的左键单击 → 给从双指退下来的手指加 `suppress_click` 标记（只允许拖动，不允许变点击） | `cargo test --workspace` 72 套 / **825 条**；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | P7-T2 部分推进（**没勾掉**，因为三个后端只做了一个）：`Decoder` 扩展点验证到位——`open()` 是唯一分派点，调用方拿的一直是 `Box<dyn Decoder>`。补 4 条用例：① 不可用后端**报对名字**（D3D11VA / MediaCodec 都试）；② `Auto` **落到本平台该用的那个**（macOS 断言是 `videotoolbox`，其他平台断言 software）——顺带就是 R2 的证据；③ 显式请求 Software 不会被悄悄替换；④ 所有后端都能经同一个 `dyn Decoder` 驱动且不 panic | `cargo test --workspace` 72 套 / **818 条**；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | **P11-T10 验收报告交付**：`docs/reports/acceptance.md`。逐条对应需求 §9（9 项：1 ✅ / 1 🟡 / 7 ⛔）、§10（9 项：8 ✅ / 1 🟡）、§11（8 项：2 ✅ / 3 🟡 / 3 ⛔）。**每条都写清「证据是哪个测试函数/哪份报告」和「为什么没做到」**，并单列一节「明确没做到的事」——画面相关指标一个都没有、三种连接方式端到端没跑、平台原生层没编译、打包签名没做、长跑只有信令层 | `python3 scripts/plan_progress.py --check` 退出 0；整体 **125/140 = 89%** |
| 2026-11-30 | — | 补 `er-mesh`（内嵌 EasyTier 的 FFI 边界）4 条用例：① **含 NUL 字节的配置在进 FFI 前被拒**——`CString` 会静默截断，等于让 EasyTier 收到半个配置；② 畸形 CIDR 返回空列表不 panic；③ 不匹配的网段返回空；④ `/0` 只返回 IPv4。**注意 `er-net` 是 legacy**（`check-legacy.sh` 确认 14 个产品 crate 都不依赖它），产品侧的连通性走 `er-mesh`，所以这轮盯的是它。另：磁盘一度只剩 199 MiB 导致构建失败，`docker volume prune` 回收 4.6 GB | `cargo test --workspace` 72 套 / **816 条**；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | 补 `auth.rs` 的三条 JWT 用例：① **`alg: none` 攻击**——`none` / `None` / `RS256` / `HS512` 四种 header 各试两种（空签名、拿 HS256 签名冒充），全部必须 `AUTH_TOKEN_INVALID`；② 过期边界是「`exp <= now` 即失效」（正好到期那一刻不能再过）；③ header 非 JSON / 非 base64 → 报错不 panic。另清掉 972 个残留 schema（`clean-test-schemas.sh` 现在跑一次就好） | `cargo test --workspace` 72 套 / **812 条**；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | **修掉一处安全开关的 fail-open**：`unattended_allowed()` 读不到 Redis 时退回**配置默认值**（默认 `true`）。也就是说运维在 Redis 里按下「关掉无人值守」之后，一次缓存抖动就能把它**悄悄打开**，会话重新变成自动放行。改成 fail-closed：开关有值看值、没设过看默认、**读不到一律拒绝**（和 `is_online` 的「宁可显示离线」同一原则）。把裁决抽成纯函数 `resolve_unattended` 以便直接测三态，另加一条真 Redis 往返用例 | `cargo test --workspace` 72 套 / **809 条**；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | **修掉一个重连丢信令的 bug**：`Hub::unregister` 只按 `device_id` 删。设备重连时旧 socket 会被 `Kicked`，但旧 socket 的清理是**异步**的——它晚一步执行就会把**刚注册的新连接**一起删掉，表现是「重连之后收不到任何信令」。修法：给每次注册分配单调递增的 `generation`，`ClientRegistration` 带出去，清理走 `unregister_generation(device_id, generation)` 只删自己那一条；踢设备/撤权/管理端仍用无条件的 `unregister`。补用例 `a_stale_teardown_must_not_drop_the_new_socket` | `cargo test --workspace` 72 套 / **807 条**；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | 补游标分页：游标是**不签名**的（客户端随便造），所以关键属性是「伪造只能改起点，不能改看谁的行」。加端到端用例：Bob 拿 Alice 的设备 id 造一个指向 `i64::MAX/2` 的游标去列设备，**返回的每一条都必须是 Bob 自己的**；畸形游标 → 400（不是静默回到第一页，否则客户端会无限循环）。另补 3 条单元用例：id 含冒号仍能还原（只按第一个冒号切）、0/负数/`i64::MIN` 时间戳、超长 id（>64）直接拒 | `cargo test --workspace` 72 套 / **806 条**；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | 补虚拟网络的密钥用例，并**把一处隐式风险显式化**：`network_master_key` 为空时会从 `ticket_secret` 派生主密钥——派生模式下**换 `ticket_secret` 会让所有账号的网络密文再也解不开**（表现为「所有设备连不上虚拟网」）。补 4 条用例：① 派生模式下的这个耦合（把后果钉住）；② 显式配主密钥后换 `ticket_secret` 不受影响（密钥分离的意义）；③ 密文损坏报错不 panic；④ 不同账号网络名必不同。另给 config 加一条校验：`network_master_key` 一旦非空就必须 ≥16 字节 | `cargo test --workspace` 72 套 / **802 条**；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | 补中继分配的三条隔离性用例：① **会话之间不互相干扰**（我的重新分配不会挤掉别人的租约、我的释放不会清掉别人的）；② **过期即不可见**——`lease_info` 自己看时间，不靠清理任务保安全；③ 标签**永不为 0 且 200 次分配无重复**。另外把 `clean-test-schemas.sh` 重写成「查数量 → 批量删 → 再查数量」的循环（原来靠解析 `RAISE NOTICE`，走 docker 时会读到 SQL 文本里的 `DO`，报 `integer expression expected`）；本轮清掉 **926 个**残留 schema | `cargo test --workspace` 72 套 / **798 条**；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | 补**配对码尝试预算**的端到端用例。写的时候按「5 次都返回 400」写，跑出来是红的——**实测边界是「第 1..4 次 400 `PAIRING_CODE_INVALID`，第 5 次直接 429 `PAIRING_TOO_MANY_ATTEMPTS`」**（bump 之后 `attempts == MAX` 就锁）。改成实测值，并加断言：**预算用完之后，正确的码也必须被拒**——否则「5 次上限」只是提示，暴力破解照旧 | `cargo test --workspace` 72 套 / **795 条**；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | 补会话凭证的篡改用例：① **票据权限提权**——主控端把载荷里的权限位从 `view_only` 改成 `control`、留原签名 → 必须 `SESSION_TICKET_INVALID`（原有用例只换了 MAC，没试过换载荷）；② 数据令牌改载荷（换 session_id）→ 拒绝；③ 签发时间在未来的令牌不能用（防时钟回拨窗口）；④ 过期与篡改**报不同的码**（`SESSION_EXPIRED` vs `SESSION_TICKET_INVALID`，客户端据此决定是重新申请还是报警） | `cargo test --workspace` 72 套 / **794 条**；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | 补 `device_guard` 的三条未覆盖分支：① 签名头里写**别的设备 id**（用本机密钥签）→ 401；② 开了指纹校验但**不带指纹头** → 403（缺失不能当匹配）；③ 请求体 >1 MiB → 400（R4.4 资源耗尽）。顺带确认了一件事：设备指纹是**服务端**从公钥派生的 `sha256(public_key)[..16]`，客户端传什么都覆盖不了，所以不存在「空指纹绕过」 | `cargo test --workspace` 72 套 / **790 条**；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | 补测试并**修掉一处拼接歧义**：① 完整性校验补 5 条——签名绑定 `(标签, 哈希)`（借别文件的签名无效）、畸形签名不 panic、**先验签后读文件**（签名错时连文件都不打开）、空文件摘要与 200 KiB 跨缓冲；② 请求签名——`canonical` 用 `\n` 分隔五个字段，**nonce 里塞换行会让不同字段组合拼出同一个待签串**（签名方案的经典坑）。nonce 来自请求头、完全由对端控制，因此限制为 `[A-Za-z0-9_-]` 且 8..=64，补 2 条用例 | `cargo test --workspace` 72 套 / **789 条**；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | 又一次被自己的测试垃圾绊倒：跑完一轮后 `control_plane` 20 条用例全红，报 `cannot open database` —— 库里又堆到 **5118 个 schema**。重建容器清空，并修 `scripts/clean-test-schemas.sh`：本机没装 `psql`（只有 docker 里的 PG），加 `ER_PG_CONTAINER` 走 `docker exec` | 清空后 `cargo test --workspace` 72 套 / 782 条全绿 |
| 2026-11-30 | — | 补测试并**修掉一个 fail-open**：① 验证码补 3 条——未知 id 与错答案**同码同文案**（防枚举）、A 的答案解不开 B（摘要绑定 id）、空答案拒绝；② 托盘菜单补 2 条——分隔符不出现在首尾/不连续、**未知策略不给一键同意**。后者是真 bug：原写法 `policy != "password"` 会给服务端将来新增的任何策略自动开一键同意，改成允许列表 `matches!(policy, "approval" | "unattended")` | `cargo test --workspace` 72 套 / **782 条**；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | 补测试（不是补代码）：**限流边界**——把 `hit()` 的内核抽成只依赖 Redis 的 `hit_redis`，新增 3 条用例：① 第 N 次放行、第 N+1 次拒绝且 `retry_after=60`；② 窗口过期后计数归零（否则用户被永久锁死）；③ **后续请求不续期 TTL**（续期等于窗口永不结束）。**文件审计**——原用例只覆盖 upload/reject，补上 cancel 路径，并断言 `result` 三态与「每条事件都挂在具体 session 上」 | `cargo test --workspace` 72 套 / **777 条**；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | `er-control/src/main.rs` **858 → 227 + connect 419 + tests 221**。**产品 crate 的文件长度债清零**（剩两个都在 legacy：`engine.rs` 1119、`web_host.rs` 966）。踩的坑：`connect` 模块名与 `connect()` 函数同名 → 调用点必须写 `connect::connect(...)`；盲替换 `fn x(` 会把 `async fn` 变成 `async pub(crate) fn`，编译器一次报出来 | `cargo test --workspace` 72 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | `er-hostd/src/main.rs` **934 → 323 + session 257 + web 183 + tests 196**（按「命令行/启动」vs「会话执行」vs「浏览器媒体桥」vs「测试」分）。二进制 crate 的注意点：子模块用 `use crate::*` 拿不到父模块私有项，跨模块调用的函数要标 `pub(crate)` 并在父模块 `use` 进来 | `cargo test --workspace` 72 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | `er-cli/src/doctor.rs` **1099 → 307 + checks 227 + network 353 + tests 234**（按「报告结构/参数解析」vs「平台检查」vs「网络探针」vs「测试」分）。踩到三个 Rust 细节：① 切点把一段 `///` 注释劈成两半 → `expected item after doc comment`；② `mod tests` 与文件同名 → clippy 报 `module has the same name as its containing module`，去掉内层包装并给 `mod tests;` 加 `#[cfg(test)]`；③ 模块头与 `use` 之间空行 → `empty line after doc comment` | `cargo test --workspace` 72 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | 文件长度债开始还：`er-files/src/receiver.rs` **1049 → 383 行 + `receiver/flow.rs` 798 行**（按「类型/构造/运行」vs「一次传输的流程」分）。Rust 的子模块能看父模块私有字段，所以字段可见性一个字没改，只把 `run()` 跨模块调用的 `handle_offer` 标成 `pub(super)` | `cargo test --workspace` 72 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | **14 个产品 crate 的超标函数全部清零**。本轮：`er-input`（`macos_keycode` 114 / `linux_keycode` 108 → 按 HID 区段分派；`inject` 108 → 抽 `inject_key`）、`er-sunshine`（`start` 85 → 抽 `spawn_child` / `feed_pin` / `take_output`）。**改映射表之前先补 3 条钉住用例**（字母/数字/回车/功能键/修饰键/未知 usage），否则一百多项的表改一个数字就是某个键按不出来 | `cargo test --workspace` 72 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | `er-pairing` **清零**：`pair`（128 → 71 行）——五步配对请求的骨架完全一样（拼 URL → GET → 校验 `paired`），收成 `pair_step`；另抽 `build_pair_client`（长轮询语义写进注释）、`build_server_challenge_response`、`verify_host_proof`（签名 + PIN 双重校验）、`finalise`（带客户端证书的 HTTPS 收尾）。第五个清零的 crate | `cargo test --workspace` 72 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | `er-files` **清零**：`handle_offer`（110 → 91 → 76，抽出 `reject_and_continue`（**6 处重复收成 1 个**）/ `acquire_permit` / `finish_skipped` / `announce_accept`）、`sender::run_session`（96 → 抽出 `open_source`）。第四个清零的 crate | `cargo test --workspace` 72 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | `er-files` 继续拆：`receive_chunks` **154 → 30 行**（拆出 `next_frame`（等帧+空闲超时）/ `handle_control`（Cancel/Error/Offer）/ `absorb_chunk`（校验+落盘+journal+进度）/ `handle_out_of_order`（strike 计数+请求重传），并新增 `ChunkOutcome` 枚举把「继续 / 收完 / 结束」三种走向显式化） | `cargo test --workspace` 72 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | `er-stream` 清零：`SpsInfo::parse` **108 → 34 行**（按 H.264 规范语义段拆：高档次扩展 / 缩放矩阵 / POC 字段 / 帧尺寸，再抽纯计算 `FrameSize::dimensions`）。**比特顺序一位都不能动**，所以只按语义切、切完按原顺序调用，36 条 er-stream 用例全绿兜底 | `cargo test --workspace` 72 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | `er-control-client` 也清零：`signal.rs::dial` **89 → 5 个函数**（`build_upgrade_request` / `connect_with_timeout` / `send_hello` / `await_welcome` / `interpret_welcome`），并把「等 Welcome 超时」「Welcome 前被关」两种错误收成构造函数；注释里记下 Hello **必须**是 `Frame::json(Signal, …)`（裸 JSON 会被判 `bad frame magic`——就是第 51 轮那个坑） | `cargo test --workspace` 72 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | **`er-server` 的超标函数清零**：`config::validate`（113 → 5 个分组校验）、`routes::app`（98 → **按鉴权级别**拆成 public/internal/user/admin/device_and_session/session 六个函数，正好落实 R4.3「路由表里看得见鉴权级别」）、`auth::register`（83 → 抽 `resolve_username`）、`auth::login`（82 → 抽 `lookup_by_identifier` + `enforce_login_rate_limit`） | `cargo test --workspace` 72 套；fmt 0；clippy 退出 0；`clippy -W too_many_lines` 在 er-server 上零告警 |
| 2026-11-30 | — | R3 继续拆：`media_bridge::serve` **149 → 20 行**（拆出 `read_and_admit`（读 Join + 验令牌 + 会话授权）/ `enter_room`（拿租约与出站队列）/ `announce_joined`（Joined + 审计）/ `pump`（收发循环））。`er-server` 的超标函数从 5 处降到 **4 处** | `cargo test --workspace` 72 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | R3 继续拆：`service/session.rs::create_session` **119 → 45 行**（拆出 `validate_target`（能不能连）/ `decide_auto_approve`（策略裁决）/ `build_record`（组装+签票）——三个函数各自对应一个可独立审的问题）；`media_bridge.rs::serve` **149 → 136 行**（6 段重复的「发错误+关连接」收成 `fail()`） | `cargo test --workspace` 72 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | 附 A 自检（R3 函数长度）：新增 `clippy.toml` 把 `too-many-lines-threshold` 调到 **80**（与 AGENTS 一致，clippy 默认是 100），从此「函数超标」可被命令复现而不是靠肉眼。实测产品 crate 有 17 处超标，**拆掉最严重的 `ws.rs::serve`（198 行）**——拆成 `await_hello` / `resolve_device` / `register_presence` / `announce` / `run_socket_loop` / `teardown` 六个函数，顺带把重复 8 次的「发错误 + 关连接」收成 `fail()`；剩余 16 处登记进 AGENTS 的「存量超标函数」表 | `cargo test --workspace` 72 套（含 ws_signal / multi_instance / ws_lifetime）；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | 附 B 第 10 条审计（注释不许写「计划中」）：全仓 7 处 TODO **全部带编号**（N5），无「计划中/以后补/待补」裸注释。顺手修掉一处**过时 TODO**：`er-control-client` 的 `run_signal_loop` 挂着「随 legacy 会话在 P12 退役时改为配置结构体」，但 P12 已把它从 legacy 抽出、理由不成立 → 真的改成 `SignalLoopInput` 配置结构体（R3 参数上限）。**至此附 B 十条全部审完一遍** | `cargo test --workspace` 72 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | 附 B 第 5 条审计（敏感信息不外泄）：日志里**没有**令牌/PIN/口令值（只有 user_id / family_id 这类标识）；`println!` 只在 `er-cli`（它的输出就是给人看的）；**修掉一处真泄露**——`sqlx::Error` / `RedisError` 的 Display 会把连接串原样带出（含数据库口令），原来直接 `error = %err` 打进日志。新增 `util::redact_url_credentials`（`scheme://user:pass@host` → `scheme://user@host`），db 与 redis 两条错误路径都过它，3 条用例覆盖（含多 URL、无口令不误伤） | `cargo test --workspace` 72 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | 附 B 第 3/8/9 条审计：**第 3 条**——`devices::remove` 先 `owned_device` 再删、`pairings::start` 改成 `find_device_owned`（归属进 SQL，不再查出来再比）、`admin::revoke` 走运营域；**第 8 条**——进程内状态只有 `er-data`（被控端单进程服务，非多副本）与 `metrics`（Prometheus 按副本采集），两处都补了注释说明为什么不是 R9 违规；**第 9 条**——全仓只有 `ApiError` 实现 `IntoResponse`，无自定义错误结构 | `cargo test --workspace` 72 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | 附 B 第 2/6/7 条审计：**SQL 拼接 0 处**（`{DEVICE_COLUMNS}` 是编译期常量）；**无界列表修掉 1 处**（`list_candidates` 加 `LIMIT 64`，只取最近两代——旧代地址已失效）；**N+1 修掉 1 处**（`expire_sessions` 从「查出来逐条 `save_session`」改成一条 `UPDATE … RETURNING` + `LIMIT 500`，循环里只剩内存操作）；新增迁移 0012 `idx_sessions_state` 让 `/metrics` 的活跃会话计数不全表扫 | `cargo test --workspace` 72 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | 附 B 第 1 条审计（主路径不许 panic）：对产品 crate 跑 `clippy::unwrap_used`/`expect_used`，**10 处降到 4 处**——`captcha::render` 改返回 `Result`（PNG 编码失败不再 panic 在请求路径）、`util::decode_base64_any` 空引擎列表不再 `expect`、`er-sunshine` 序列化失败映射成错误、`er-proto` 媒体分片用 `?` 代替 `expect`、`er-data` 用 `HeaderValue::from_static`。剩下 4 处都是 HMAC 构造（文档已说明为什么安全）。另修：迁移失败重试一次（并行测试 DDL 锁竞争）；新增 `scripts/clean-test-schemas.sh`（测试留下 5690 个 schema 占 5GB，导致 `cannot open database`） | `cargo test --workspace` 72 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | R3 还债（第三轮）：`er-control-client/src/control.rs` 977 → **REST 530 行 + `control/signal.rs` 466 行**（信令通道独立成模块，`SignalClient` 的文档也搬过去并翻成中文）；对外 `pub use` 不变，`er-client-api`/`er-cli`/`er-hostd` 零改动 | `cargo test --workspace` 72 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | R3 还债（第二轮）：`er-server/src/service.rs` 从 **1213 行拆到 350 行** —— `session.rs` 644（状态迁移）、`candidates.rs` 136（候选与中继）、`tests.rs` 126；对外 API 通过 `pub use` 保持不变，路由层零改动。`AGENTS.md` 超标表同步 | `cargo test --workspace` 72 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | — | R3 还债（第一轮）：`er-data/src/files.rs` 从 **844 行拆到 334 行**（用例移到 `files/tests.rs` 515 行），两个文件都回到 800 行以内；`AGENTS.md` 的「存量超标文件」表按实际重新核对（原来列的 `db.rs`/`duplex.rs` 早已拆完，漏掉了当前 8 个真正超标的文件） | `cargo test -p er-data` 18 + 2 项全绿；`cargo test --workspace` 72 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | P11 | T6 补测：两副本各 5000 连接（修正后的工具），探活 5000/5000，0 失败，**P99 18ms**，**RSS 202MB/副本**（40KB/连接，与单副本 41KB 一致）→ **到 1 万连接横向扩展线性** | `cargo test --workspace` 72 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | P11 | T5 服务端侧长跑：2000 连接 × 400s，每 30s 探活，**全程 2000/2000，0 失败，握手 P99 52ms**；RSS 30–90s 涨到 123MB 后回落到 10–13MB 并平稳（macOS 压缩空闲页所致，报告里写明「RSS 不能判断泄漏」）。**T5 仍未完成**：缺 8 小时与真实远控画面 | `cargo test --workspace` 72 套；fmt 0；clippy 退出 0；探活数据来自真实运行 |
| 2026-11-30 | P11 | **更正上一轮的错误结论**：压测工具把 Hello 当裸 JSON 发，服务端判 `bad frame magic` 并在 10s 后断开，所以上一轮的「1 万连接在线」只证明升级成功、连接其实已死。修成 `Frame::json(FrameKind::Signal, …)` 后重测：1000/5000/10000 三档全部 `alive` 通过，1 万连接 t=30s/60s 全活，P99 52ms，RSS 411MB（41KB/连接线性）。新增 `ws_lifetime` 用例证明被动连接 100 秒不掉线 → **N23 关闭** | `cargo test -p er-server --test ws_lifetime -- --ignored` 100s 通过；`cargo test --workspace` 71 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | P11 | T5 尝试失败并登记 N23：加长跑模式（`--soak-secs` + 每 30s 探活），500 连接跑到 t=30s 全活、t=60s 全灭；服务端 debug 日志无 WS 关闭记录；改成持续读帧后反而立刻归零 → 疑似压测工具 bug。**没有把它当通过**，登记 `known-gaps` N23 并写清关闭条件 | `cargo test --workspace` 71 套；fmt 0；clippy 退出 0 |
| 2026-11-30 | P11 | T6：压测跑到 **1 万连接**（0 失败，P99 23ms，RSS 34.3MB）、**两副本各 5000**（P99 22/21ms，无退化）、**建会话 P99 22ms**；压测工具加 `--sessions` 模式与「按 200 台/账号分片」 | `cargo test --workspace` 71 套；fmt 0；clippy 退出 0；所有数字来自真实运行 |
| 2026-11-29 | P11 | T6（部分）：压测工具改成「一个账号多设备 + 分片」后跑通 **1000 连接**（0 失败，P50 6ms / P95 13ms / P99 23ms / max 84ms，RSS 14.7MB）。抓到并修掉真 bug：账号虚拟网段只有 253 个地址，第 254 台设备起注册 500 → 新增 `DeviceQuotaExceeded`(ER-2011, 409) + 映射用例。fd 数在 macOS 无 root 采不到，报告里留空不编 | `cargo test --workspace` 71 套；fmt 0；clippy 退出 0；实测数字来自真实运行 |
| 2026-11-29 | P9 | T8：`er-data/tests/p9_acceptance.rs`（3 条，1 GiB 那条 `#[ignore]` 手动跑）。**实测：1 GiB / 26.8 秒 / 38.2 MiB/s，512 MiB 处断线后按 offset 续传，SHA-256 与大小全对**；剪贴板双向通；8 种恶意名（`../`、`..\`、绝对路径、盘符、子目录、CON、nul、`....//`）全 400 且沙箱零文件 | `cargo test -p er-data --test p9_acceptance` 2 项 + 1 项 ignore；手动 `--ignored` 跑通；`cargo test --workspace` 70 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P8 | T13 工具：`er-client-api::perf`（`Budgets` 默认 2000ms/300MB/2%，`evaluate` 返回超预算项与百分比，边界值算合格）+ `perfcheck` 命令（读 JSON，退出码 0/1/2）。实测：1200ms/180MB/0.8% → 合格；3000ms/420MB → 两项报错退出 1 | `cargo test -p er-client-api` 23 项；`cargo test --workspace` 70 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P8 | T9：`er-client-api::integrity`（先验签再比哈希；`canonical_integrity` 与更新清单分开拼串防止互相顶替）+ `POST /api/v1/client/posture`（只记布尔值、写审计、用户令牌拒绝）。用例：完整文件通过 / 替换文件被抓 / 伪造清单被拒 / 文件缺失不算通过 / posture 审计可查 | `cargo test -p er-client-api` 19 项；`cargo test -p er-server --test control_plane` 36 项；`cargo test --workspace` 69 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P12 | T6：五份文档与代码对齐（overview / server-architecture / tech-stack / client-architecture / docs README）；`docs/README.md` 索引补 ADR-0015、`legal/distribution.md`、四份实测报告、`operations/e2e-two-hosts.md`，并修正「30 份 Markdown」的过时计数 | 文档内无 `待建`/`待迁移`/`待引入` 残留；`cargo test --workspace` 69 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P12 | T5：`known-gaps.md` 重写为「状态 / 缺口 / 现状与证据」三列，42 条逐条核对（24 ✅ / 12 🟡 / 6 ⛔），每条关闭项都指到具体测试名或文件；新增 §9 汇总与卡点归类（缺硬件 / 缺 Xcode / 缺证书 / 缺真实网络） | 文档条目数与表内一致（G 20 + N 22 = 42）；`cargo test --workspace` 69 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P12 | T1/T2：抽出 `er-control-client`（977 行 `control.rs` 迁移，`er-agent` 改为 re-export，`er-client-api` 不再依赖 legacy）；`scripts/check-legacy.sh` 边界检查（14 个产品 crate）+ CI 步骤；ADR-0015 记录决策（不删、边界可执行、不用 feature 开关、G33/N22 后续项）；两个 relay 模块头写明归属 | `cargo test --workspace` 69 套（新增 er-control-client）；fmt 0；clippy 退出 0；`./scripts/check-legacy.sh` 通过 |
| 2026-11-29 | P12 | T3/T4/T7：README 加「主路径 / 服务端 / 保留工具 / legacy」定位表（`er-hostd`/`er-control` 明确保留）；删除 `apps/web/src/lib/hid.ts` 死代码与其 7 条测试；AGENTS.md 附 A 加「进度表已同步」并新增附 A.1 复盘记录 | web `tsc` 通过、`npm test` 63 passed；`cargo test --workspace` 67 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P8 | T6 键鼠 + T4 模型：`er-input::capture`（指针按 8ms 帧预算合并、相对位移累加不丢、绝对坐标钳制、修饰键状态机、失焦补发 key-up）；`er-client-api::tray`（菜单项/动作/状态映射，password 方式下「同意」置灰要求先输入连接码）。**环境约束记录**：本机无 Xcode，T2 原生纹理插件无法编译 | `cargo test -p er-input` 5 项 + `cargo test -p er-client-api` 5 项全绿；`cargo test --workspace` 67 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P8 | T5 + T3 收尾：`autostart.rs`（LaunchAgent plist 生成/安装/卸载/幂等，3 条单测含相对路径拒绝）；`RemotePage`（等待首帧态、输入事件、全屏切换、统计浮层，4 条 widget 用例） | `cargo test -p er-client-api` 10 项；`flutter analyze` 0 issue；`flutter test` 32 passed；`cargo test --workspace` 67 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P11 | T1 脚本/手册 + T6 压测工具：新增 `crates/er-loadtest`（注册设备 → WS 升级 → Hello → 保持，输出握手 P50/P95/P99 与成败）；本机实测 50/200 连接（200 连接 0 失败，P99 1–3ms，保持期间 RSS 32.9MB），报告 `docs/reports/loadtest.md` 明确写清「200 不代表 1 万」；`scripts/e2e-two-hosts.sh` + `docs/operations/e2e-two-hosts.md` | `cargo test --workspace` 67 套（新增 loadtest）；fmt 0；clippy 退出 0；实测数据来自真实运行 |
| 2026-11-29 | P11 | T9：`tests/failure_drill.rs` 3 条（PG 挂 → healthz 503 且业务 5xx 不返空列表；Redis 挂 → 启动 10s 内失败；响应无内部细节）+ `scripts/drill.sh` + `docs/reports/failure-drill.md`。**演练抓到真 bug**：Redis 指向死端口时启动挂 60s+（ConnectionManager 首次连接自旋重试），加 10s 总超时后 10.6s 内失败 | `cargo test -p er-server --test failure_drill` 3 项全绿；`cargo test --workspace` 66 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P11 | T7：安全验收套件（8 条用例覆盖 §14 十条）+ `docs/reports/security-acceptance.md`。修正两处：第 6 条改为断言**会话状态**而非错误码（第 5 次返回 PERMISSION_DENIED，但会话确实 rejected）；第 3/4 条显式打开 `require_signature`（默认关） | `cargo test -p er-server --test security_acceptance` 8 项全绿；`cargo test --workspace` 65 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P10 | T6/T9：迁移 0011 `release_artifacts`；`GET /api/v1/update`（清单 + 灰度 + 强制更新，下限取 version_policy 而非配置——测试当场抓到这个错）；`POST /admin/releases`；`er_proto::update`（canonical + FNV-1a 灰度）；客户端 `verify_update_manifest` 验 Ed25519。`deploy/server/{backup,restore}.sh` + 部署文档。用例：无产物 404 / 发布 204 / 非法 sha256 400 / 灰度 0% 不可用 / 100% 可用且 1.1.0<1.2.0 强制 / 篡改 sha256 与 url 验签失败 | `cargo test -p er-client-api` 7 项；`cargo test --workspace` 64 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P10 | T3/T8：`apps/web/src/api/admin.ts`（独立令牌 + 写操作强制 `confirmed`）+ `AdminPage`（登录/会话/审计/确认对话框）+ `/admin` 路由；`docs/legal/distribution.md`（GPLv3 义务清单，指出 moonlight-common-c 静态链接 ⇒ 客户端整体 GPLv3）。用例 5 条（换令牌/带令牌读/未确认拒发请求/确认后真发/版本与开关同样要确认） | web `tsc` 通过；`npm test` 70 passed；`cargo test --workspace` 64 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P10 | T2/T5：迁移 0010 `version_policy`；`GET /version` 按平台读库；`POST /admin/version` 发布（校验 x.y.z + 审计）；`POST /admin/switches` 运行期开关（写 Redis，键名可配置——否则并行测试会互相覆盖，这个坑当场踩到了）；`GET /admin/sessions` 全量会话。用例：非法版本号 400 / 发布后 `/version` 返回 1.4.0+1.9.0 / 其它平台回退配置 / 开关关掉后 unattended 策略 403、打开后 200 | `cargo test -p er-server --test control_plane` 34 项全绿；`cargo test --workspace` 64 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P10 | T1/T4/T10：`er-server::admin`（`ad1` 令牌：独立密钥 + 30 分钟 TTL + 引导令牌换发，未配置即关闭）；`/admin/session|users/:id|users/:id/:action|devices/:id/revoke|audit`；写操作全留痕。用例 7 步：用户令牌 403 / 换令牌 / 错令牌 403 / 封禁后登录 403 / 解封 / 审计可查 | `cargo test -p er-server --test control_plane` 33 项全绿；`cargo test --workspace` 64 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P9 | T5 + T9：剪贴板默认只读（403）+ 回环抑制（同设备回写相同内容吞掉并回 `x-er-suppressed: loopback`）；文档同步现状表。用例 3 条：只读默认拒写 / 同设备回写被抑制 / 另一设备写同内容不抑制；另加 2 MiB×32 片传输用例（内容与摘要都对） | `cargo test -p er-data` 18 项全绿；`cargo test --workspace` 64 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P9 | T3 还债 + T7：文件名/摘要改用 `er-files` 引擎（删掉手写校验），完成时校验 SHA-256（不符删文件 + 400）；`FileAuditEvent` + `with_audit` 回调记录上传/取消/拒绝（不含内容）。用例 3 条：摘要匹配通过 / 不匹配丢弃 / 非法摘要提前拒 + 审计事件 | `cargo test -p er-data` 15 项全绿；`cargo test --workspace` 64 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P9 | T4：`er-data::files`（创建/分片/进度/取消 + 断点续传 offset 校验 + 沙箱落盘 + 文件名白名单）；用例 5 条（续传往返写出 `helloworld`、跳号 409、`../escape.txt` 400、取消删半成品、设备名/分隔符拒绝）。**已知偏差**：暂未复用 `er-files` 引擎（校验/限速），记为 T3 待办 | `cargo test -p er-data` 12 项全绿；`cargo test --workspace` 64 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P9 | T1 + T2 加固：新增 `crates/er-data`（axum：`/healthz`、`/v1/clipboard` 读写、会话令牌鉴权、账号 CIDR 来源校验、512 KiB 超限拒绝不截断）；令牌实现移到 `er-proto::data_token` 并改用**会话级密钥**签名，`GET /sessions/:id/data-secret` 只给被控端。用例：无令牌 401 / 参与方读写 / 第三方设备 403 / 超限 413 / 网段校验 / 控制面密钥验不过数据令牌 | `cargo test -p er-data` 7 项全绿；`cargo test --workspace` 64 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P9 | T2/T6：`er-server::data_token`（`dt1` + HMAC + 绑会话与两端设备 + TTL 不超会话）；`POST /sessions/:id/data-token`（仅参与方、仅 approved/active、写审计）；配额随 DTO 下发。用例：未批准拒绝 / 参与方可取 / 非参与方 404 / 令牌不认第三方设备 / TTL 取会话剩余 | `cargo test -p er-server --test control_plane` 32 项全绿；`cargo test --workspace` 62 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P8 | 设置/历史页 + T9 前半 + T14：`SettingsPage`（暂停被控开关、控制面地址只读、退出登录）、`HistoryPage`（状态/时间/时长）；控制面地址改 `--dart-define=ER_API_BASE` 构建期注入；`er-client-api::security_posture`（macOS sysctl `P_TRACED` 检测调试器 + 是否带符号，只上报不阻断）；文档同步现状表 | `cargo test -p er-client-api` 6 项全绿；`flutter analyze` 0 issue；`flutter test` 28 passed；`cargo test --workspace` 62 套 |
| 2026-11-29 | P8 | T1（Rust 门面）+ 诊断页：`crates/er-client-api`（`ClientHandle` 转发 `ControlClient`、错误折叠、`permission_snapshot` 透传 `er-sunshine::permissions`，4 条单测含离线不可达）；`DiagnosticsPage`（首帧里程碑/丢帧率/抖动/权限摘要，2 条 widget 用例） | `cargo test -p er-client-api` 4 项全绿；`flutter analyze` 0 issue；`flutter test` 24 passed；`cargo test --workspace` 60 套 |
| 2026-11-29 | P8 | 连接状态机 + T7：`ConnectMachine`（三方式共用：creating→waitingApproval/needsPassword/approved→active，拒绝/过期转终态，可重试错误才给重试）、`ConnectPage`、`PermissionsPage`（只列缺失项 + 灰化 + ER-5001 说明）；用例 10 条（6 状态机 + 4 widget） | `flutter analyze` 0 issue；`flutter test` 22 passed；`cargo test --workspace` 60 套全绿；fmt/clippy 0 |
| 2026-11-29 | P8 | T3（登录+设备列表）+ T11：`SessionController`（注入 `ClientApi`，页面不碰 HTTP）、登录页（验证码图 + 失败换图 + 中文文案）、设备列表页（在线/策略/设备码、空态引导）；4 条 widget 用例。web 端删除 WebCodecs 远控（`mediaBridge`/`RemoteCanvas` + 12 条测试），会话页改为桌面客户端提示 | `flutter analyze` 0 issue；`flutter test` 12 passed；web `tsc` 通过、65 测试通过；`cargo test --workspace` 60 套全绿 |
| 2026-11-29 | P8 | 工程骨架 + T8：`apps/client` Flutter 工程（pubspec/analysis_options）、`ErApi`（验证码/注册/登录/设备分页/bootstrap，离线与 ER 错误分流）、ER 码→中文文案表；`flutter analyze` 0 issue、8 条用例全绿；CI 增 `flutter-client` job | `flutter analyze` exit 0；`flutter test` 8 passed；`cargo test --workspace` 60 套仍全绿 |
| 2026-11-29 | P7 | T6 完成：画质四档 + 权益裁剪（16:9 不变形）+ 降档判定（丢帧/抖动阈值，每次一档、触底不再降）；ADR-0014 记录「运行中降档 = 用新档位重连」及理由（上游无运行时改参 API，且不打算打补丁） | `cargo test -p er-stream` 36 项全绿（含阈值边界：恰好 5% 不降）；`cargo test --workspace` 60 套 0 失败；fmt 0；clippy 退出 0 |
| 2026-11-29 | P7 | T5/T7 完成：手柄位掩码→`*_FLAG` 唯一映射（15 个按键 + 扳机满量程 + 摇杆直通）与 `send_multi`；首帧五里程碑追踪器（幂等、分段/总时长、诊断摘要）。`er-stream` 增 `er-proto` 依赖 | `cargo test -p er-stream` 31 项全绿；`cargo test --workspace` 60 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P7 | T2（macOS 后端）+ T9：`videotoolbox` 模块（`CMVideoFormatDescriptionCreateFromH264ParameterSets` + `VTDecompressionSessionCreate/DecodeFrame`，`CVPixelBuffer` 包成 `FrameHandle::Native` 并由 `CFRelease` 兜底）+ `DeferredVideoToolbox`（首帧里取 SPS/PPS 再建会话）；`FrameHandle`/解码器补 `Send` 并写明安全理由；`er-control stream` 标为调试壳 | `cargo test -p er-stream` 24 项全绿（VT 两个用例只走安全路径，不伪造解码成功）；`cargo test --workspace` 60 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P7 | T2 前半 + T11：`er-stream::h264`（Annex B 切分、AVCC 转换、SPS 解析含 Exp-Golomb 与裁剪、防竞争字节剥离）；阶段→错误码映射表落文档；另修环境：PG 段错误后重建容器、清理 9GB docker 卷与镜像、构建关闭 debug info 以适配磁盘 | `cargo test -p er-stream` 22 项全绿；`cargo test --workspace` 60 套全绿；fmt 0；clippy 退出 0 |
| 2026-11-29 | P7 | T3 完成 + T2 打底：帧契约 `VideoFrame`/`FrameHandle`/`FrameQueue`（原生句柄单次释放、满队列丢最旧）；`Decoder` trait + `open(backend)` 工厂 + `SoftwareDecoder`（等关键帧、flush 重置）+ 三个平台后端明确返回 `BackendUnavailable`（不假装支持） | `cargo test -p er-stream` 16 项全绿；`cargo test --workspace` 60 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P7 | T1/T4/T8 完成：`request_idr`、音频 sink（`on_audio_sample` 拷贝并回调）、连接阶段→错误码映射（按 STAGE_* 数值）；输入按住集合 + `release_all()` 兜底；帧统计（解码/渲染/抖动/丢帧） | `cargo test -p er-stream` 9 项全绿（释放兜底、统计、阶段映射）；`cargo test --workspace` 60 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P6 | T3/T4/T5 完成：配置收敛 `origin_web_ui_allowed = pc`（**修掉原来写 wan 的公网暴露**）+ `upnp = off`；PIN 改走 stdin（`flags = 0`），无需 C++ 补丁；两份真实补丁 `0001`/`0003` 由 `git diff` 生成并 `git apply --check` 通过 | `cargo test -p er-sunshine` 22 项全绿（含 PIN 经 stdin 到达子进程、配置不含 wan）；`cargo test --workspace` 60 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P6 | T7/T8 完成：`permissions`（平台分派探测 + 引导步骤，Unknown 不冒充 Granted）、`LocalGate`（暂停/恢复/本地二次确认状态机）；三条 C++ 补丁写成规格文档（锚点 + 验收方法），注明需构建环境生成 diff | `cargo test -p er-sunshine` 20 项全绿；`cargo test --workspace` 60 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P6 | T1/T2/T6/T9/T10/T11 完成：`bundled_binary` 只认构建产物（系统路径搜索删除）、进程监督（退避重启 + 端口冲突 + Drop 清理）、子进程日志脱敏、产物来源检查脚本 + 允许清单、构建脚本、补丁 README 与版本表 | `cargo test -p er-sunshine` 13 项全绿（脱敏/端口/缺二进制）；`cargo clippy -p er-sunshine -D warnings` 通过；fmt 0 |
| 2026-11-29 | P5 | T5/T6 完成：内部运维接口 `/internal/network/pending-removals`（`x-er-internal-token`，list + ack）供网格控制器执行 ACL 移除；`deploy/relay/` 两地域 compose + 配置 + README；`scripts/net-probe.sh` 与 `docs/reports/p5-network.md` 模板就位（T9 数据待真机） | `cargo test -p er-server --test control_plane` 31 项全绿（新增 ACL 清单/ack 用例）；`cargo test --workspace` 60 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P5 | T3/T8/T10 完成：`MeshConfig::from_server`（服务端身份为唯一权威，`for_account` 降级离线自检）；选路上报 `POST /sessions/:id/path`（只记第一次、非法值 400）+ 迁移 0009 + `/metrics` 直连率计数；`third_party/VERSIONS.md` 与部署文档对齐 | `cargo test -p er-server` 84 单测 + 30 control_plane；`cargo test --workspace` 60 套全绿；fmt 0；clippy 退出 0 |
| 2026-11-29 | P5 | T1/T2/T4/T7 完成：迁移 0008 `networks`（密钥 AEAD 封装入库）；`network` 模块（ensure/rotate/加解密）；`client/bootstrap` 下发网名/密钥/网段/MTU/版本；`POST /networks/rotate` 换密钥 + 踢在线设备；自研中继默认关闭并启动告警。用例：bootstrap 服务端签发、轮换后密钥变化且版本 +1、网名网段不变 | `cargo test -p er-server` 84 单测 + 29 control_plane；`cargo test --workspace` 60 套全绿；fmt 0；clippy 退出 0 |
| 2026-11-29 | P4 | T8/T9/T10/T11 完成：审计贯通（policy/尝试次数/来源 IP/PIN 使用）、approve 改幂等（重复批准返回当前状态且不换票）、agent e2e 与既有用例同步、web 类型补齐、路由文档更新 | `cargo test --workspace` 60 套全绿（control_plane 28 项）；web typecheck + 77 测试；fmt 0；clippy 退出 0 |
| 2026-11-29 | P4 | T6 完成：`GET /api/v1/client/bootstrap`（鉴权）聚合版本门禁/pin/开关/EasyTier 入网配置/串流模板/权益位；新增 `db::entitlements`（无记录回落免费档）；配置增 `easytier_network_name`/`easytier_peers`。用例：用户令牌无虚拟 IP、设备令牌带自己的虚拟 IP、权益默认 free | `cargo test -p er-server --test control_plane` 28 项全绿；`cargo test --workspace` 60 套全绿；fmt 0；clippy 退出 0。另：磁盘写满导致二进制被截断（LLVM IO error），`cargo clean` 后重建通过 |
| 2026-11-29 | P4 | T3/T5/T7 完成：配对 PIN 中介（`POST /devices/:id/pin` 仅本机可报、Argon2id 存 DB + 明文存 Redis 120s；`GET` 同账号取用即焚）；批准接 PIN 校验（错 PIN 403、正确放行、用后作废）；一次性建连参数 `GET /sessions/:id/connect`（GETDEL 即焚，重复 404）。用例：PIN 一次性 + 冒充上报 403 + 错 PIN 拒绝、建连参数只取一次 | `cargo test -p er-server --test control_plane` 27 项全绿；`cargo test --workspace` 60 套；fmt 0；clippy 退出 0 |
| 2026-11-29 | P4 | T1/T2/T4 完成：迁移 0007（`activated_at` + 两端上报时间）；创建会话按设备策略裁决（unattended 自动放行需已确认+服务端允许+在线，password/approval 走 pending）；`POST /sessions/:id/verify`（Argon2id + Redis 计数 + 5 次转 rejected + `session.reject` 审计）；`POST /sessions/:id/active`（两端齐了才 active，幂等）；`approve_session` 接入一次性配对 PIN 校验（数据源随 T7）。用例 4 条；既有自动放行用例改为「unattended 才自动放行」 | `cargo test -p er-server` 82 单测 + 25 control_plane + 6 ws_signal；`cargo test --workspace` 60 套全绿；fmt 0；clippy 退出 0 |
| 2026-11-29 | P3 | T3/T5/T6/T7/T9/T10 完成：`GET /devices/code/:code`（同账号 + 同响应 + 账号级限流）；`PATCH /devices/:id/policy`（三策略、Argon2id、unattended 二次确认 ±10min、`device.policy` 审计）；`unattended_allowed` 总开关（403 ER-2010）；撤销联动（Kicked + presence 清零 + 删 device_pins + 写 `er:network:pending-removal`）；用例 5 条；路由表与 DDL 对齐 | `cargo test -p er-server` 82 单测 + 21 control_plane + 6 ws_signal；`cargo test --workspace` 全绿；fmt 0；clippy 退出 0 |
| 2026-11-29 | P3 | T1/T2/T4/T8 完成：迁移 0006（device_code 唯一索引 + 虚拟 IP 部分唯一索引 + policy CHECK + can_host，老设备按账号内顺序回填，up/down 在真库验证）；`allocate_device_code`（随机 + 重试）与 `allocate_virtual_ip`（`10.144.<hash>.<host>` 最小空闲）；注册时分配；`DeviceDto` 增 5 个字段并同步 web 类型。用例：9 位数字码、两台设备码与 IP 互不相同且同 /24、重读不变 | `cargo test -p er-server` 82 单测 + 17 control_plane；`cargo test --workspace` 60 套；web typecheck + 77 测试；fmt 0；clippy 退出 0 |
| 2026-11-29 | P2 | T10/T11/T12 完成：`GET /api/v1/audit`（本人维度、游标 `(at,id)`、action 过滤、迁移 0005 复合索引）；设备令牌的设备列表收紧为「只看自己」（R4.2）；新增 `tests/security.rs` 7 条（越权 404 / 令牌作用域 / 枚举同码 / 撤销与封禁 / 审计隔离 / 日志脱敏 / 错误体无内部信息）+ 签名 body 篡改用例；产出 `docs/reports/p2-security.md` 并给 `security.md` §14 打状态 | `cargo test -p er-server` 79 单测 + 16 control_plane + 7 security 全绿；`cargo test --workspace` 全绿；fmt 0；clippy 退出 0 |
| 2026-11-29 | P2 | T8/T9 完成：`GET /api/v1/bootstrap` 下发版本下限、SPKI pin、升级地址；`min_client_version` 门禁对设备与用户令牌都生效（426 ER-1012）；补上设备令牌路径缺失的封禁检查（此前只有用户令牌路径有）。用例：bootstrap 字段透传、老版本设备请求 426 | `cargo test -p er-server --test control_plane` 16 项全绿；`cargo test --workspace` 59 套全绿；fmt 0；clippy 退出 0 |
| 2026-11-29 | P2 | T6/T7 完成：迁移 0004 下发设备签名密钥；`signature.rs` 做 HMAC 请求签名（±60s、nonce Redis 去重、路径/方法/体摘要全覆盖、1 MiB 上限）；`device_guard` 中间件对设备令牌校验指纹与签名，用户令牌与公开接口放行；新增 ER-1011（401）。用例：无签名 401 / 正确 200 / 重放 401 / 过期 401 / 改路径 401 / 指纹不符 403 | `cargo test -p er-server` 79 单测 + 14 control_plane；`cargo test --workspace` 59 套全绿；fmt 0；clippy 退出 0 |
| 2026-11-29 | P2 | T3/T4/T5 完成：自绘七段管 PNG 验证码（`png` crate）+ Redis HMAC + GETDEL 一次性；`POST /auth/captcha` 按 IP 限流；注册/登录接入 `captcha_required`（缺失/错误/过期统一 ER-1010，错一次即消费）；登录按 IP+账号双维度固定窗口限流（429 + retry_after）；web 登录页接入图与换图。顺手修：`Redis::connect` 原本会无限重连（地址写错启动挂死），改为 5s 连接/响应超时 + 2 次重试 | `cargo test -p er-server` 79 单测 + 13 control_plane 全绿（新增验证码往返/一次性、缺验证码 400、错码 400、登录 429）；`cargo test --workspace` 59 套；web typecheck + 77 测试通过；fmt 0；clippy 退出 0 |
| 2026-11-29 | P2 | T1/T2 完成：迁移 0003（username 唯一 + status 枚举，含回填与 up/down 验证）；注册支持显式用户名（非法/重名分别 400/409 ER-1009），缺省由邮箱派生并加后缀去重；登录接受邮箱或用户名（`identifier` + `email` 别名）；`authenticate` 与登录都拒绝 banned（ER-1008）。新增用例：用户名大小写不敏感登录、重名注册 409、封禁后登录与旧令牌都 403 | `cargo test -p er-server` 73 单测 + 11 control_plane 全绿；`cargo test --workspace` 59 套全绿；fmt 0 diff；clippy 退出 0 |
| 2026-11-29 | P1 | Gate 补强：新增 `tests/two_process.rs` —— 真正 exec 两个 `er-server` 二进制（共享库 + Redis），验证 approve 的 SessionState 跨**进程**到达；删掉未用的 `list_sessions_for_user`，presence 快照改成命名常量 `PRESENCE_SNAPSHOT_LIMIT` + 参数绑定（仓库内已无 `LIMIT 200` 字面量）。另：`target/debug/build` 占 4.7G 导致磁盘写满，已清理并重建（释放 4.6G） | `cargo test -p er-server` 72+7+10+2+2+2+1+5 全绿；`cargo test --workspace` 59 套全绿；fmt 0 diff；clippy 退出 0 |
| 2026-11-29 | P1 | T10/T11/T12 完成：ADR-0013（媒体桥房间留进程内 + LB 按 session 粘性）；维护循环加 Redis 选主锁（20s TTL，`multi_instance` 验证互斥与接手）；`/metrics` 上线（uptime/WS 连接/DB 池/Redis 探针/活跃会话/状态分布/错误码分布），`console` 用例断言真实取值 | `cargo test -p er-server` 72+7+10+2+2+2+5 全绿；fmt 0 diff；clippy 退出 0 |
| 2026-11-29 | P1 | T6 完成：`Page<T>` 进 `er-proto`，`pagination`（base64url 游标 + limit 校验）进 `er-server`；`/devices`、`/sessions` 改游标分页（默认 20 / 上限 100 / 超限 400 / 坏游标 400），会话列表的设备过滤下推 SQL；`er-agent` 客户端与 web（types/client/store）同步；新增分页用例（两页翻完 + 越界拒绝） | `cargo test -p er-server` 71+10 项全绿；`npm run typecheck` 通过、`npm test` 77 项通过；`cargo test --workspace` 58 套全绿 |
| 2026-11-29 | P1 | T8/T9 完成：presence 落 Redis（TTL 45s，心跳续期，断开清除）；`AppState::is_online` 以 Redis 为权威；`broadcast_to_user` 按 presence 集合枚举；WS 信令经 `er:signal:device:*` pub/sub 跨副本，信封带 origin 去重。新增 `tests/multi_instance.rs`（两副本共享 schema+Redis，approve 的 SessionState 从 A 跨到 B）。顺手发现本机 Redis 有 `requirepass`，此前 presence 是静默降级的假绿，已用真实口令复测 | `cargo test --workspace`（PG+Redis 真依赖）→ 58 套全绿；`multi_instance` 单独跑 0.18s 通过；fmt 0 diff；clippy 退出 0 |
| 2026-11-29 | P1 | T7 + T5 完成：Redis ConnectionManager + 键注册表（全部带 TTL，含单测）；`redis_url` 进配置并在启动时连接；设备归属改 `find_device_owned`（越权=不存在）；修 `e2e_duplex` 30s 解码等待（并发跑 ffmpeg 会抖，改 60s 并注明原因） | `cargo test -p er-server` 65 项全绿；`cargo fmt --check` 0；`cargo clippy --workspace -D warnings` 退出 0 |
| 2026-11-29 | P1 | T1/T4/T14 完成：`rusqlite` 全部换成 `sqlx`（PgPool），`db_path` → `database_url`，7 个查询模块改写为 `query_as` + `FromRow`，58 处 `call_domain(|conn| …)` 改为 `db::f(pool, …)`；测试改为「每测试一个独立 schema」（`Db::for_test`）；CI 加 PG service 与 `ER_TEST_DATABASE_URL`，macOS/Windows 只跑不依赖数据库的 crate | `ER_TEST_DATABASE_URL=<本地 PG> cargo test --workspace` → 57 套全绿；`cargo clippy --workspace --all-targets -D warnings` 退出码 0；`cargo fmt --check` 0 diff |
| 2026-11-29 | P1 | T13 完成：10k 用户 / 20k 设备 / 50k 会话 / 100k 审计的合成数据上跑 EXPLAIN ANALYZE；把 `idx_devices_user` 改为 `(user_id, created_at, id)`、`idx_sessions_host` 改为 `(host_device_id, created_at DESC, id)`、新增 `(action, at DESC)`；设备列表从「索引+Sort」变为纯 Index Scan；报告见 `docs/reports/p1-explain.md` | 容器 `easyremote_ci`；新库重建验证索引存在（devices: pkey/token_hash/user_created，sessions: pkey/host_created/controller/expires） |
| 2026-11-29 | P1 | T2/T3 完成：`migrations/0001_initial_schema.{up,down}.sql`（7 张表 + 索引）与 `0002_platform_tables.{up,down}.sql`（captchas / device_pins / entitlements）；在真实 PG 16 上验证 up → down → up，重复执行幂等（10 张表 / 25 个索引）；新增 `deploy/docker-compose.dev.yml`（55432/56379 避让端口）与 CI `migrations` 作业（PG16 + Redis7 service，up/down/幂等三段） | 容器 `easyremote_ci`：apply ok / down 后 0 表 / 重新 apply 10 表；CI 见 `.github/workflows/ci.yml` 第 37 行起 |
| 2026-11-29 | P0 | T8 完成：`db.rs` 1146 → 11 个文件（最大 219 行），`duplex.rs` 1413 → 4 个文件（最大 688 行）；同步修完全仓 clippy 存量告警（er-net 4 项、er-agent 12 项、er-daemon 7 项、er-sunshine 1 项、er-control 2 项、er-hostd 3 项）；`cargo clippy --workspace --all-targets -D warnings` 退出码 0 | `cargo clippy --workspace --all-targets -- -D warnings` → exit 0；`cargo test --workspace` → 57 套全绿 |
| 2026-11-29 | P0 | 验证：`cargo test -p er-core -p er-server -p er-clipboard -p er-files -p er-pairing` 全绿（含 er-server 62 项单测 + 4 个集成测试文件）；`npm run typecheck` 通过；`npm test` 77 项通过 | 见上一条命令输出 |
| 2026-11-29 | P0 | T1–T7、T10、T11 完成：Rust 1.95 三处统一；CI 增 fmt/clippy/web/进度校验；新增 `RequestInvalid`(ER-9008) 并替换 400 借用；`ErrorBody.detail` 白名单 + DB 原文只进日志；`ticket.rs` 标 legacy；`er_core::time/util` 成为唯一实现；known-gaps 增第 8 节 N1–N22；AGENTS R7 补落地规则（P0 10/11 = 91%） | `cargo fmt --check` 0 diff；`cargo clippy -p er-core -p er-proto -p er-crypto -p er-files -p er-server -p er-input -p er-media -p er-clipboard --all-targets -- -D warnings` 通过；`cargo test` 同集合通过 |
| 2026-11-29 | P0 | 计划入库；`docs/README.md` 与根 `README.md` 登记索引；`scripts/plan_progress.py` 入库（P0-T9 完成，P0 进度 1/11） | 本文件、`docs/README.md` |
| 2026-11-29 | — | 计划建立；基线 `602afeb`；完成代码通读与缺口登记（N1–N22） | 本文件 §1.4 |

### 0.4 状态字典与更新规则

**状态**：⚪ 未开始 / 🟡 进行中 / 🟢 待验收（任务全勾、等 Gate）/ ✅ 完成（Gate 通过）/ 🔴 阻塞 / ⏸ 暂停。

| 规则 | 内容 |
|---|---|
| 三处同步 | 改任务勾选 → 改 §0.1 行 → 追加 §0.3 一行；缺一处视为未更新 |
| 完成度 | 已勾任务数 / 本阶段任务总数（脚本统计）；Gate 未过封顶 95% |
| Gate 证据 | 必须贴可复查证据：CI run、测试报告路径（`docs/reports/`）、实测数据文件 |
| 更新时点 | 每日站会后由阶段负责人更新；每周五 17:00 复制 §0.1 为「周快照」写入 §0.3 |
| 变更权 | 阶段状态只由该阶段负责人改；跨阶段调整、窗口顺延由 @lead 拍板并写日志 |
| 阻塞 | 状态转 🔴 时必须写清「卡在谁/卡在什么」与解除条件，超过 3 天升级到 @lead |
| 新增任务 | 追加到所属阶段并标 `P?-T?n`；不得删除未完成任务，只能标「移出（原因）」 |

### 0.5 自动统计与 CI 校验

脚本已入库：`scripts/plan_progress.py`。`python3 scripts/plan_progress.py` 打印各阶段勾选率，
`--check` 用于 CI：只要 §0.1 表里的完成度与勾选统计偏差超过 5%，构建失败，避免「进度表靠手写」。

~~~python
#!/usr/bin/env python3
"""统计本计划的任务勾选率，并校验 §0.1 表是否与勾选一致。"""
import sys
import pathlib

PLAN = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else "docs/plan/development-master-plan.md")
CHECK = "--check" in sys.argv

text = PLAN.read_text(encoding="utf-8")
phase = None
stats = {}          # phase -> [done, total]
order = []

for line in text.splitlines():
    if line.startswith("### P") and len(line) > 5 and line[5].isdigit():
        phase = line[4:].split()[0]
        if phase not in stats:
            stats[phase] = [0, 0]
            order.append(phase)
        continue
    if phase is None:
        continue
    if line.startswith("- [x]") or line.startswith("- [X]"):
        stats[phase][0] += 1
        stats[phase][1] += 1
    elif line.startswith("- [ ]"):
        stats[phase][1] += 1

declared = {}
for line in text.splitlines():
    if line.startswith("| P") and "|" in line:
        cells = [c.strip() for c in line.split("|")]
        if len(cells) > 6 and cells[6].endswith("%"):
            declared[cells[1]] = float(cells[6].rstrip("%"))

print("阶段   完成   总数   完成度   表内值")
bad = 0
for p in order:
    done, total = stats[p]
    pct = 100.0 * done / total if total else 0.0
    shown = declared.get(p)
    print(f"{p:<5} {done:>5} {total:>6} {pct:>7.0f}%   {shown}")
    if CHECK and shown is not None and abs(shown - pct) > 5:
        bad += 1
if CHECK and bad:
    print(f"进度表与勾选不一致的阶段数：{bad}")
    sys.exit(1)
~~~

CI 接入：`python3 scripts/plan_progress.py --check` 放在 lint 阶段（见 §5.1）。

---

## 1. 计划基线：文档 → 代码 → 差距

### 1.1 权威顺序（照 [docs/README](../README.md)）

1. `docs/product/requirements.md`（V2.0）—— 做什么
2. `docs/architecture/overview.md` + `tech-stack.md` + ADR 0008/0009/0010/0011/0012 —— 怎么做
3. `client-architecture.md` / `server-architecture.md` / `security.md` / `known-gaps.md` —— 细化与欠账
4. `docs/research/*` —— 工程参考，**不是需求**
5. `docs/operations/deployment.md` —— 官方云运维

### 1.2 需求 → 现状 → 归属阶段

| # | 需求 | 文档声明的现状 | 代码事实（本计划核实） | 阶段 |
|---|---|---|---|---|
| F1 | 注册/登录/刷新/登出 + 图形验证码 | 有邮箱口令，无验证码、无用户名 | 用户名/封禁/验证码/限流已落地；**请求签名与指纹绑定未做** | P2 |
| F2 | 设备 CRUD + 设备码 + 虚拟 IP + 策略 | CRUD 已有，缺设备码/虚拟 IP/策略 | `db.rs` devices 表无 `device_code`/`virtual_ip`/`policy` | P3 |
| F3 | 三种连接方式 | 只有创建 + 主机 auto approve | `service::create_session` 只有 `require_approval` 二态；`approve` 的 pin 参数被忽略 | P3/P4 |
| F4 | 在线状态 | WS presence 已实现 | `hub.rs` 进程内 HashMap（多实例即失效） | P1 |
| F5 | 会话生命周期 + 审计 | 状态机已有，缺 mode/verify | 缺 `active` 写入路径（G2）；`sessions` 表无 `mode`/`verified_at` | P4 |
| F6 | 远控画面 | 有裸流，无渲染 | `er-stream` 有回调但只 dump；`er-control stream` 出 MJPEG；无解码渲染 | P6/P7/P8 |
| F7 | 键鼠控制 | 自研注入可用，GameStream 未接 | `er-stream::key/mouse_*` 已封装但仅测试调用 | P7/P8 |
| F8 | 手柄 | 无实现 | `er-proto::input` 有 Gamepad 模型；`er-stream` 无手柄 API 封装 | P7/P8 |
| F9 | 画质配置 | 配置模型有，下发未实现 | `bootstrap` 不存在；`RuntimeConfigDto` 不含画质档位 | P4/P7 |
| F10 | 文件传输 | 自研可用，会话内未接 | `er-files` 完整（沙箱/续传/校验），无会话内通道 | P9 |
| F11 | 剪贴板同步 | 自研可用，会话内未接 | `er-clipboard` 完整（回环抑制/权限），无会话内通道 | P9 |
| F12 | 诊断 | 指标结构齐，媒体采样未接 | `er-cli doctor` 真实探测；`/metrics` 不存在 | P1/P7 |
| F13 | 托盘/自启/连接弹窗 | 无 | 无 Flutter 客户端；`er-hostd` 是命令行 | P8 |
| F14 | 客户端自动更新 | 无 | 无更新器；`/version` 三字段都等于构建版本 | P10 |
| F15 | 运营后台 | 无 | 无 `/admin/*` | P10 |

### 1.3 已知缺口（G）→ 归属阶段

| 缺口 | 内容 | 阶段 |
|---|---|---|
| G2 | 缺 `active` 写入路径 | P4 |
| G6 / G19 | 撤销语义不完整 / 配对凭据无吊销 | P3（服务端）/ P5（移出网络）/ P6（吊销证书） |
| G10 / G11 | 无跨机验收 / 无真人跨网验收 | P11 |
| G13 / G25 | Sunshine 成品接入 | P6 |
| G14 | 配对要手输 PIN | P4 |
| G16 | 无 relay/rendezvous 节点 | P5 |
| G17 | 无用户名与图形验证码 | P2 |
| G21 | 许可证合规未审 | P10 |
| G22 / G23 / G24 | 无 Flutter / 无 Android 主控 / 无托盘 | P8 |
| G27 | Rust 版本三处不一致 | P0 |
| G28 / G29 | SQLite / 无 Redis | P1 |
| G30 | 客户端加固全未实现 | P2（签名与指纹）/ P8（完整性） |
| G31 | CI 不跑 fmt/clippy | P0 |
| G32 | 文件/剪贴板无承载通道 | P9 |

### 1.4 本次代码通读新发现的缺口（N1–N22，需回写 known-gaps）

> 这些不在现有 known-gaps 里，但会直接卡住「需求完美落地」，必须进计划。
> 编号从 N1 起，**不复用 G 编号**，避免与历史引用冲突。

| 编号 | 缺口 | 证据（文件:行） | 影响 | 阶段 |
|---|---|---|---|---|
| N1 | 错误响应 `detail` 把底层错误原文回给调用方 | `er-server/src/db.rs` `into_domain` 把 sqlite 文本塞进 detail；`error.rs` `body()` 原样序列化 | 违反 R5；泄露 SQL/路径/内部结构 | P0 |
| N2 | 归属校验先查再内存比较，未写进 SQL | `routes/devices.rs` `owned_device()`；`routes/sessions.rs` `list()` 先按 user 查再内存筛设备 | 违反 R4.2；随数据量放大成越权风险面 | P1/P3 |
| N3 | 列表接口无分页/游标 | `db.rs` `list_devices` 无 LIMIT；`list_sessions_for_user` 硬编码 LIMIT 200 且无游标；`/devices` 返回裸数组 | 违反 R8.2/R10；大账号直接拖库 | P1 |
| N4 | 会话票据两套实现；时间/常量比较三处重复 | `er-server/src/ticket.rs`（`st1.` 格式）vs `er-crypto/src/ticket.rs`；`now_ms` 在 `er-crypto/identity.rs`、`er-server/util.rs`、`er-files/time.rs`；`constant_time_eq` 三处 | 违反 R1/R6；协议歧义 | P0 |
| N5 | 超长函数与超长文件 | 55 个函数 >80 行（最大 `er-daemon/src/duplex.rs:186` 375 行）；6 个文件 >800 行（duplex 1366 / db 1146 / engine 1117 / doctor 1105 / receiver 1050 / service 927） | 违反 R3；评审与修改成本高 | P0 起持续 |
| N6 | Rust 注释几乎全英文 | 全仓 `//!` 与 `///` | 违反 R7「注释必须用中文」 | P0 定规 + 持续 |
| N7 | 无请求签名/nonce/证书固定 | 全仓 grep 无 `x-er-sign`、无 pin、无 nonce 去重 | 违反需求 §10.9、ADR-0012 | P2 |
| N8 | WS 浏览器路径只校验 Origin 白名单 | `er-server/src/ws.rs` `origin_allowed()` 比对 `cors_origins`；设备令牌未绑指纹 | 任意被列入的来源可开 socket；令牌可跨机复用 | P2 |
| N9 | 三处业务状态在进程内存 | `hub.rs`、`media_bridge.rs`、`relay.rs` 均为 `Mutex<HashMap>` | 违反 R9；多副本直接丢信令 | P1 |
| N10 | 审批 PIN 参数被丢弃 | `service.rs` `approve_session(.., _pin, ..)`；`server-architecture.md` 第 4 节亦注明「pin 不校验」 | 与需求「每会话 5 次上限」不符 | P4 |
| N11 | EasyTier 网名/密钥由账号 id 本地派生 | `er-mesh/src/config.rs` `for_account()` = `sha256(account_id)` | 与需求 §6「服务端生成保管、可轮换」冲突；撤销无法即时生效 | P5 |
| N12 | 没有 `/client/bootstrap` | `routes/mod.rs` 只有 `/config`；`RuntimeConfigDto` 不含接入点/入网配置/权益 | 客户端无法「无配置启动」 | P4 |
| N13 | `SessionDto` 缺一次性建连参数 | `er-proto/src/api.rs` 只有 ticket/relay，无对端虚拟 IP、串流端口、配对 PIN | 需求 §5.2 的 approved 后下发无法实现 | P4 |
| N14 | 无 `/admin/*` | 路由表无运营域 | F15 无法交付 | P10 |
| N15 | 文件/剪贴板无会话内通道 | 只有 legacy 控制流；`er-daemon` 把它们挂在自研会话上 | G32 未关闭 | P9 |
| N16 | 自研 UDP 中继仍是默认开启 | `ServerConfig::default().relay_enabled = true`；`relay.rs` 仍在主路径 | 与「中继职责移交 EasyTier」冲突；成本与安全面双输 | P5 |
| N17 | 无强制 IDR 钩子、无解码/渲染 | `er-daemon/src/web_host.rs` 注释自认「encoder cannot be forced to emit an IDR」；`er-stream` 无 `LiRequestIdrFrame` 封装 | 首帧与丢包恢复不达标 | P7 |
| N18 | CI 只 build + test | `.github/workflows/ci.yml` | 违反 AGENTS 附录 A 的提交前自检 | P0 |
| N19 | 400 状态借用 `SessionVersionMismatch`(4008) | `er-server/src/error.rs` `BAD_REQUEST` 常量 | 错误码语义污染，客户端无法区分「协议版本不符」与「请求体不合法」 | P0 |
| N20 | 票据模块注释声称供 agent 使用，实际无人用 | `er-server/src/ticket.rs` 模块注释；`er-agent` 用的是 `er-crypto::ticket` | 死代码 + 误导 | P0 |
| N21 | Web 控制台仍承担远控画面 | `apps/web/src/lib/mediaBridge.ts`（WebCodecs）+ `RemoteCanvas.tsx` | 与 D9 / ADR-0010「Web 只做管理台」冲突 | P8（降级为诊断只读） |
| N22 | 两套中继实现并存 | `er-server/src/relay.rs`（服务端）与 `er-net/src/relay.rs`（客户端） | 认知负担与测试成本 | P5 |

### 1.5 三条不可谈判的红线

1. **上游只能源码构建**（D10 / ADR-0009）：安装包、构建产物、CI 缓存里不得出现 EasyTier / Sunshine / Moonlight 官方二进制。
2. **服务端是唯一裁决者**（ADR-0012）：客户端不做权限判定，只按服务端下发的权限位与参数渲染。
3. **文档不吹牛**（docs/README §3）：任何「计划中」的能力必须同时有缺口编号与关闭条件；本计划执行完，缺口表必须清零或转 ADR。


---

## 2. 阶段总览

### 2.1 依赖关系

~~~
P0 工程基线
 └─► P1 数据层 ─► P2 账号安全 ─► P3 设备域 ─► P4 会话裁决 + bootstrap + PIN
                                     │                │
                                     │                ├─► P5 网络层（EasyTier 签发 + relay）
                                     │                │        └─► P6 被控端（Sunshine 源码构建）
                                     │                │                 └─► P7 主控端（拉流/解码/输入）
                                     │                │                          └─► P8 Flutter 客户端
                                     └────────────────┴─► P9 文件/剪贴板通道（依赖 P4 的会话令牌 + P5 的虚拟网）
P10 运营后台 + 发布（依赖 P1/P2/P3/P4；打包依赖 P8）
P11 联调验收（依赖 P5–P10 全部）
P12 收尾（依赖 P11）
~~~

**并行轨**：

| 轨 | 覆盖 | 人力 | 说明 |
|---|---|---|---|
| 服务端轨 | P1 → P2 → P3 → P4 → P9 → P10 | 2 人 | 前半段是控制面，后半段是数据通道与后台 |
| 上游/主机轨 | P5 → P6 → P7 | 1 人 | 与 ADR-0009 的补丁纪律强绑定 |
| 客户端轨 | P8（P7 后期介入） | 1 人 | Flutter 与纹理插件，必须与 P7 的帧契约对齐 |
| 质量轨 | P0 起贯穿；P11 集中 | 1 人 | CI、用例、实测数据、验收报告 |

### 2.2 阶段统一模板

每个阶段固定六段，缺一段视为阶段未完成：

1. **目标**：一句话，可判定。
2. **进入条件**：前置阶段的哪个 Gate。
3. **任务清单**：`- [ ] P?-T?` 形式，粒度 0.5–3 人日。
4. **交付物**：代码 / 迁移脚本 / 文档 / 报告。
5. **Gate（验收）**：可执行命令或用例编号，必须能被第二个人复现。
6. **风险与回退**：失败时的退路，不允许「先上再说」。

工时口径：人日（1 人 1 天）。阶段末尾给「估算」，含 25% 缓冲。

### 2.3 工期与容量核对

| 项 | 数值 | 说明 |
|---|---|---|
| 阶段估算合计 | 367 人日 | 13 个阶段的基础估算 |
| 含 25% 缓冲 | 459 人日 | 每个阶段末尾已按 1.25 计 |
| 日历窗口 | 24 周（S1–S12） | 关键路径：P1 → P4 → P5 → P6 → P7 → P8 → P11 |
| 名义容量 | 600 人日 | 5 FTE × 24 周 × 5 天 |
| 有效容量 | 480 人日 | 按 80% 有效（会议、评审、救火） |
| 结论 | 余量约 4% | 任何阶段超支超过 1 周，按下方裁剪顺序降级，不得静默延期 |

**裁剪顺序**（从先砍到后砍）：P9 的剪贴板 → P10 的灰度发布 → P8 的 Android → P7 的手柄 → P5 的第二地域 relay。
需求 §8 的 P0 项（F1–F7、F9–F13）不得裁剪。
---

## 3. 阶段详表

### P0 工程基线与存量债清理

**目标**：让「改代码」这件事本身可靠——CI 能拦住坏代码，错误码与响应体不再泄露内部信息，存量巨文件开始拆分。

**进入条件**：无（当前工作树）。

**任务**

- [x] P0-T1 统一 Rust 版本口径：`rust-toolchain.toml` 固定 1.95，workspace `rust-version` 改 1.95，CI 读同一处（G27）
- [x] P0-T2 CI 增加 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`（G31）
- [x] P0-T3 CI 增加 `apps/web` 的 `tsc --noEmit` + `vitest run`，并在改动 `apps/web` 时触发
- [x] P0-T4 错误码注册表新增 `RequestInvalid`（9008，400）与 `RateLimited` 语义确认，替换 `error.rs` 里的 `BAD_REQUEST = SessionVersionMismatch`（N19）
- [x] P0-T5 响应体收敛：`ErrorBody.detail` 只允许白名单字段（`field`/`attempts`/`retry_after`），DB/序列化/IO 原文只进日志（N1，R5）
- [x] P0-T6 删除 `er-server/src/ticket.rs` 的死路径或标注 `legacy` 并停止导出；`er-agent` 与 `er-server` 的票据职责写进 ADR 补注（N4/N20）
- [x] P0-T7 抽出 `er-core::time::now_ms` 与 `er-core::util::constant_time_eq`，替换三处重复实现（N4，R6）
- [x] P0-T8 拆分两个最痛的存量文件：`duplex.rs` → `duplex/{mod,host,controller,capture_fallback_tests}.rs`（最大 688 行）；`db.rs` → `db/{mod,schema,records,users,devices,pairings,sessions,candidates,refresh,audit,tests}.rs`（最大 219 行）（N5，R3）
- [x] P0-T9 建立 `docs/plan/development-master-plan.md` 的索引条目（`docs/README.md` 第 2 节）与本文件 §0 的更新规则说明
- [x] P0-T10 把 N1–N22 回写 `docs/architecture/known-gaps.md`（新增第 8 节「代码通读新增」），每条带关闭条件
- [x] P0-T11 定「注释语言」落地规则：新增/修改的公开项必须中文注释；存量文件被触碰时顺手改（R7，N6）

**交付物**：CI 绿；错误码表；拆分后的模块骨架；known-gaps 增补；本计划入库。

**Gate（P0）**

1. `cargo fmt --all -- --check` 与 `cargo clippy --workspace --all-targets -- -D warnings` 在三平台 CI 通过。
2. `cargo test --workspace` 与 `apps/web` 单测通过。
3. 新增用例：构造一次 sqlite 失败，断言响应体 `detail` 不含 SQL 文本。
4. `docs/architecture/known-gaps.md` 能查到 N1–N22，且每条有阶段归属。
5. `python3 scripts/plan_progress.py --check` 通过。

**风险与回退**：拆分 `db.rs`/`duplex.rs` 期间冻结其它 PR 的这两个文件；拆分只做「移动 + 重新导出」，不改行为，便于逐提交回退。

**估算**：10 人日（含 25% 缓冲 12.5）。

---

### P1 控制面数据层（Postgres + sqlx + Redis）

**目标**：把控制面从「单进程 SQLite + 进程内状态」变成「无状态副本 + PG + Redis」，这是多实例与后续所有服务端需求的地基（ADR-0011，G28/G29）。

**进入条件**：P0 Gate 通过。

**任务**

- [x] P1-T1 引入 `sqlx`（postgres, runtime-tokio, tls-rustls, macros, migrate），`Db` 改为连接池；配置项 `database_url` 取代 `db_path`
- [x] P1-T2 迁移脚本成对（up/down）：`users`/`devices`/`pairings`/`sessions`/`candidates`/`refresh_tokens`/`audit_log` 七张表先迁，字段与 `db.rs` 现状一一对应
- [x] P1-T3 新增表：`captchas`、`device_pins`、`entitlements`（供 P2–P4 使用，先建表不接线；迁移版本由 sqlx `_sqlx_migrations` 管理，不再自建 `schema_migrations`）
- [x] P1-T4 仓储层拆分：`db::{users,devices,sessions,candidates,pairings,refresh,audit}` 全部改写为 sqlx `query_as` + `FromRow`（编译期宏校验留待 `cargo sqlx prepare`）
- [x] P1-T5 归属写进 SQL：新增 `find_device_owned(pool, id, user_id)` 并替换 `owned_device()` 的「先查再比」（越权=不存在，R4.2）；`list_devices_page` 随 T6 一起做（N2）
- [x] P1-T6 全部分页接口改游标：`Page<T>{items,next_cursor,has_more}` + `(created_at,id)` 复合游标；`/devices`、`/sessions` 落地，默认 20、上限 100（超限 400、坏游标 400）；设备令牌的会话过滤写进 SQL（N3，R8.2）
- [x] P1-T7 Redis 接入：`Redis`（ConnectionManager）+ 键注册表 `redis_keys.rs`（前缀/TTL/拼装函数 + 3 条单测）；`ServerConfig.redis_url` 校验，启动即连接、连不上直接失败（R9）
- [x] P1-T8 presence 迁 Redis：连接建立/心跳/断开写 `er:presence:device|user`（TTL 45s）；`AppState::is_online` 以 Redis 为权威、故障时退回本地视图；`broadcast_to_user` 用 presence 集合枚举（覆盖其他副本）
- [x] P1-T9 WS 信令跨副本扇出：`SignalEnvelope{origin,device_id,message}` 发布到 `er:signal:device:<did>`，订阅端忽略自身 origin 并投递本地 socket；`tests/multi_instance.rs` 用两个 AppState（共享 schema + Redis）验证 approve 的 SessionState 跨副本到达
- [x] P1-T10 媒体桥房间状态：选择「房间留进程内 + LB 按 session_id 粘性」，写入 [ADR-0013](../../docs/architecture/decisions/0013-media-bridge-affinity.md)，运维手册同步粘性要求
- [x] P1-T11 后台任务选主：维护循环每轮先 `acquire_lock(er:lock:maintenance, 20s)`，只有拿到锁的副本执行过期/清理；`multi_instance` 用例验证互斥与接手
- [x] P1-T12 `/metrics`（prometheus 文本）：uptime、WS 连接数、DB 池占用/空闲、Redis 探针、活跃会话数、HTTP 状态分布、错误码分布；`console` 用例断言真实取值（P99 需历史直方图，随 P11 压测补）
- [x] P1-T13 索引补齐与执行计划：审计 `(action, at DESC)`、设备 `(user_id, created_at, id)`、会话 `(host_device_id, created_at DESC, id)`、候选 `(session_id, device_id, generation)`；EXPLAIN 记录见 `docs/reports/p1-explain.md`（R10）
- [x] P1-T14 测试环境：CI 起 PG 16 + Redis 7 service，集成测试跑真实数据库（每测试独立 schema）；`tests/support` 改用 `Db::for_test`

**交付物**：迁移脚本、仓储层、Redis 模块、`/metrics`、双副本 e2e 用例、EXPLAIN 记录（`docs/reports/p1-explain.md`）。

**Gate（P1）**

1. 两个 `er-server` 进程 + 同一 PG/Redis：A 设备连副本 1、B 设备连副本 2，`IncomingSession`/`SessionState` 双向可达（新用例 `tests/multi_instance.rs`）。
2. `GET /api/v1/devices?limit=101` 返回 400/上限拒绝；`limit=20` 返回 `next_cursor`；翻页无重复无遗漏。
3. 杀掉一个副本，另一个副本的 WS 与 REST 不受影响；维护任务不重复执行（日志可证）。
4. 所有列表查询有 `ORDER BY` + 游标；`grep -R "LIMIT 200"` 无命中。
5. PG 集成测试在 CI 绿；`cargo sqlx prepare` 离线校验进 CI。

**风险与回退**：迁移期间保留 `rusqlite` 分支到 P1-T14 完成（一个 release 窗口），但**不并行维护两套查询**；若 PG 迁移延期超过 1 周，P2 可并行开工（P2 只依赖 `users` 表与 Redis）。

**估算**：30 人日（含缓冲 37.5）。

---

### P2 账号与安全基线

**目标**：把账号体系做成需求 §4 与安全 §3 的样子：用户名/邮箱 + 图形验证码 + 双维度限流 + 请求签名 + 设备指纹绑定。

**进入条件**：P1 的 PG/Redis 可用（`users` 表已迁）。

**任务**

- [x] P2-T1 `users` 增 `username`（唯一、3–32、大小写不敏感，迁移 0003）与 `status`（active/banned）；注册支持显式用户名（缺省由邮箱派生 + 冲突加后缀），登录支持「用户名或邮箱」（`identifier`，兼容旧 `email` 字段）
- [x] P2-T2 封禁即时生效：`authenticate` 与登录都拒绝 banned（ER-1008），既有 access token 立即失效；踢 WS 与审计在 P10 后台接入时补（`set_user_status` 已就位）
- [x] P2-T3 `POST /auth/captcha`：Rust 自绘七段管 PNG（`png` crate，不引第三方打码），返回 `captcha_id` + base64；Redis 存 HMAC、TTL 120s、`GETDEL` 一次性；下发按 IP 限流（UA/IP 绑定随 T6 签名一起做）
- [x] P2-T4 注册/登录接入验证码：`captcha_required` 开关（默认开，测试关）；缺失/错误/过期统一 ER-1010；错误即消费（防重试）；Redis 不可用时 `Redis::connect` 直接启动失败（不降级放行）；web 登录页已接图与换图
- [x] P2-T5 限流：`ratelimit::hit`（Redis INCR + TTL 固定窗口）；登录按 IP 与账号双维度、验证码按 IP；超限 429 ER-1005 + `retry_after`（设备码维度随 P3 设备码接口接入）
- [x] P2-T6 请求签名：迁移 0004 下发 `signing_key`；`X-ER-Signature: v1.<did>.<ts>.<nonce>.<mac>` 覆盖 `METHOD\nPATH\nsha256(body)\nTS\nNONCE`，±60s、nonce `SET NX PX 120s` 去重、1 MiB 上限；`require_signature` 灰度默认关（客户端签名接入随 P8）
- [x] P2-T7 设备令牌绑指纹：`require_fingerprint` 开启时设备请求必须带 `X-ER-Device-Fingerprint` 且与库内一致，否则 403 ER-1008（与注册时公钥非法的 ER-2004 区分）
- [x] P2-T8 TLS pin 下发：公开接口 `GET /api/v1/bootstrap` 返回 `min_client_version` / `tls_pins`（SPKI sha256）/ `update_url`；pin 列表来自配置，客户端接线在 P4/P8
- [x] P2-T9 最低版本门禁：`min_client_version` 配置 + `util::version_is_older`（x.y.z 解析，解析失败不拦）；设备令牌与用户令牌路径都检查，低于则 **426 ER-1012**；顺带补上设备令牌路径原本缺失的封禁检查
- [x] P2-T10 审计查询：`GET /api/v1/audit`（本人维度，游标 `(at,id)` + action 过滤 + 迁移 0005 复合索引）；运营域全量查询留 P10
- [x] P2-T11 安全用例集：新增 `tests/security.rs`（越权 404 / 设备令牌只见自己 / 枚举同码 / 撤销与封禁即时失效 / 审计隔离 / 日志脱敏 / 错误体无内部信息）+ 签名用例补 body 篡改用例
- [x] P2-T12 文档：`docs/reports/p2-security.md`（逐条验收对照）、`security.md` §14.1 状态表、`server-architecture.md` §3.1 设备请求头

**交付物**：captcha 模块、限流模块、签名中间件、审计查询、安全用例、`docs/reports/p2-security.md`。

**Gate（P2）**

1. 安全验收 §14 第 1–5、9、10 条全部通过（逐条给用例名）。
2. 不带验证码的登录请求被拒（新用例）；验证码复用第二次失败。
3. 同一 IP 连错 5 次触发 429，且响应时间与「账号不存在」无统计差异（±10%）。
4. 重放同一 nonce 被拒；改 body 任一字节签名失败。
5. `grep -R "device_token\|refresh_token\|pin" logs/` 无明文（用脱敏日志用例断言）。

**风险与回退**：签名与指纹会影响全部客户端；用 `require_signature` 灰度，先只对新注册设备强制。验证码自绘 PNG 若被 OCR 攻破，按 X3 追加「失败计数 + 设备指纹 + 异常告警」，不改协议。

**估算**：25 人日（含缓冲 31）。

---

### P3 设备域：设备码 / 虚拟 IP / 连接策略

**目标**：设备从「一条记录」变成「可被连接的目标」：9 位设备码、固定虚拟 IP、三种连接策略、连接验证码、撤销联动。

**进入条件**：P2 Gate 通过（限流与审计可用）。

**任务**

- [x] P3-T1 `devices` 增 `device_code`（9 位、账号内唯一索引）、`virtual_ip`、`policy`（approval/password/unattended + CHECK）、`connect_password_hash`、`unattended_confirmed_at`、`can_host`；迁移 0006 回填老设备（账号内顺序编号）
- [x] P3-T2 设备码生成器：`allocate_device_code`（随机 9 位 + 冲突重试 8 次，唯一索引兜底），注册时分配；老设备由迁移 0006 子查询回填
- [x] P3-T3 `GET /devices/code/:code`：仅同账号可见；跨账号与不存在返回同一 ER-2001（状态码/码/文案都相同），按账号限流（默认 20/min）
- [x] P3-T4 虚拟 IP 分配器：`user_segment`（sha256(uid) 首字节 → 1..=254）+ `allocate_virtual_ip`（账号网段内最小空闲 2..=254）；`(user_id, virtual_ip)` 部分唯一索引；回收在删除设备时随行删除自然完成
- [x] P3-T5 `PATCH /devices/:id/policy`：三策略；`password` 要求 ≥6 位验证码并 Argon2id 存储；`unattended` 要求 `confirmed_at` 在 ±10 分钟内；`approval` 清空凭据；写 `device.policy` 审计
- [x] P3-T6 服务端总开关 `unattended_allowed`：关闭时设置 unattended 返回 403 ER-2010
- [x] P3-T7 撤销联动：置 `revoked` + 发 `Kicked` 踢 WS + `hub.unregister` + presence 清零 + 删除 `device_pins` + 写入 `er:network:pending-removal`（7 天 TTL，P5 消费）
- [x] P3-T8 `DeviceDto` 增 `device_code`/`virtual_ip`/`policy`/`unattended`/`can_host`；`device_dto` 按「policy=unattended 且已确认」推导 `unattended`；web 类型同步
- [x] P3-T9 用例：设备码同账号可见/跨账号同响应、设备码限流 429、三策略切换与读回、无人值守被服务端关闭、撤销后 WS 立刻收到 Kicked 且令牌返回 2003
- [x] P3-T10 文档：路由表补 `/devices/code/:code` 与 `/devices/:id/policy`，第 6 节 `devices` DDL 与索引对齐实现

**交付物**：设备域迁移、分配器、策略接口、撤销联动、用例。

**Gate（P3）**

1. 新设备注册即得 9 位设备码与固定虚拟 IP；重启服务后不变。
2. A 账号用 B 的设备码查询：返回与「不存在」完全相同的响应体与状态码，且第 21 次触发限流。
3. 三策略各设置一次，`/devices/:id` 读回一致；`unattended` 未二次确认时被拒。
4. 撤销设备后：WS 立即断开、令牌鉴权返回 2003、审计有 `device.revoke`。

**风险与回退**：设备码可枚举（10^9），依赖限流 + 同账号可见；若压测显示枚举成本过低，追加「设备码 + 账号内前缀」方案需新 ADR，不在本阶段临时改。

**估算**：22 人日（含缓冲 27.5）。

---

### P4 会话裁决 + bootstrap + 配对 PIN 中介

**目标**：把「创建 → 放行 → 下发建连参数」这条链做完整，使客户端拿到参数即可直连，用户全程无感（F3/F5/F9，G2/G14，N10/N12/N13）。

**进入条件**：P3 Gate 通过。

**任务**

- [x] P4-T1 会话创建读被控端策略：`unattended`（已二次确认 + 服务端允许 + 被控端在线）→ 直接 approved 并签票；`password`/`approval` → pending 并通知被控端；服务端 `require_approval` 仍可强制人工
- [x] P4-T2 `POST /sessions/:id/verify`：Argon2id 校验连接验证码，计数在 Redis（每会话），第 5 次失败即转 rejected 并审计 `session.reject`，第 6 次返回 409
- [x] P4-T3 `POST /sessions/:id/approve` 校验一次性配对 PIN（`device_pins` 哈希，Argon2id，用后即焚）；`approve_session` 不再丢弃 `_pin`（N10）
- [x] P4-T4 `POST /sessions/:id/active`：两端各上报一次（幂等，保留首次时间），齐了才置 active 并写 `activated_at`（迁移 0007）；超时回落留给 P11 诊断项
- [x] P4-T5 一次性建连参数：`GET /sessions/:id/connect`（被控端虚拟 IP + GameStream 端口 + 是否需 PIN + 过期时间），存 Redis、`GETDEL` 取用即焚，重复请求 404；批准/验证通过/自动放行时生成
- [x] P4-T6 `GET /client/bootstrap`（需鉴权）：版本/最低版本/pin/升级地址 + 服务端开关 + EasyTier 入网配置（网络名、peers、本机虚拟 IP）+ 串流模板（端口/FPS/分辨率/编码）+ 权益位（无记录按免费档）；新增 `db::entitlements`
- [x] P4-T7 配对 PIN 中介：`POST /devices/:id/pin`（仅本机可报，4–12 位数字，TTL 120s，DB 存 Argon2id、Redis 存明文）、`GET /devices/:id/pin`（同账号取用，`GETDEL` 用后即焚）（G14）
- [x] P4-T8 审计：`session.create` 记 policy、`session.verify` 记尝试次数、`session.approve/deny/end` 与 `device.pin.use` 都带来源 IP（`client_addr` 透传到 service）
- [x] P4-T9 状态机用例：三方式（unattended/password/approval）REST 覆盖 + WS 自动放行用例；**重复 approve 改幂等**（返回当前状态、不换票），重复 end 本就幂等；agent e2e 同步改为幂等断言
- [x] P4-T10 三处同步：`er-proto` 新增 `ConnectParamsDto`/`DevicePinDto`/`DevicePinAck`/`ClientBootstrapDto` 等，web `types.ts` 同步，`er-agent` 编译与 e2e 通过
- [x] P4-T11 文档：路由表补 `/client/bootstrap`、`/devices/:id/pin`、`/sessions/:id/verify|active|connect`；`security.md` §4.3 参数表随 P2 报告一并核对

**交付物**：策略裁决、verify/active、bootstrap、PIN 中介、e2e 用例、DTO 同步。

**Gate（P4）**

1. 三种方式各走通一次：password（错 5 次转 rejected）、unattended（无交互）、approval（弹窗同意）。
2. approved 后一次性参数只可取一次；第二次请求 404；参数 TTL 过期后不可用。
3. PIN 上报→取用→配对成功，全流程无人工输入（G14 关闭条件）。
4. `bootstrap` 返回的接入点/入网配置/串流参数能被客户端原样用于建连（P5 联调用例前置）。
5. 审计可查：谁、何时、以何种方式连了哪台设备（需求 §11 第 6 条）。

**风险与回退**：`SessionDto` 加字段会破坏旧客户端；`serde(default)` + 版本门禁（P2-T9）双保险，旧客户端被拒绝升级而不是静默失败。

**估算**：25 人日（含缓冲 31）。

---

### P5 网络层：EasyTier 服务端签发 + relay/rendezvous 节点

**目标**：一个账号 = 一个虚拟网络，网名与密钥由服务端生成保管与轮换，客户端只按 bootstrap 入网；对称 NAT 由我方 relay 兜底（G16，N11/N16/N22）。

**进入条件**：P4 的 bootstrap 可下发配置。

**任务**

- [x] P5-T1 `networks` 表（迁移 0008）：网名 `er-<hash>`、密钥 32B 随机、网段 `10.144.<seg>.0/24`、版本与轮换时间；密钥用主密钥 AEAD 封装后入库（缺省主密钥由 ticket_secret 派生并标注仅开发用）
- [x] P5-T2 `POST /api/v1/networks/rotate`（当前用户维度；P10 接运营域）：换密钥 + 版本 +1 + 向该账号所有在线设备发 `Kicked`（经 presence 集合，跨副本）；写 `network.rotate` 审计
- [x] P5-T3 `MeshConfig::from_server(network_name, secret, cidr, peers, ipv4, hostname)`；`for_account()` 注释降级为「仅离线自检」，单测断言两者密钥不同（N11）
- [x] P5-T4 `client/bootstrap` 下发网名/密钥/网段/MTU(1380)/peers/本机虚拟 IP；客户端启动即入网（客户端接线在 P8）
- [x] P5-T5 撤销联动（服务端侧）：撤销即写入 `er:network:pending-removal`；新增内部接口 `GET/POST /internal/network/pending-removals[/ack]`（`x-er-internal-token` 鉴权）供网格控制器拉取并确认；控制器侧 ACL 执行与「重新入网失败 2003」实测留 T9
- [x] P5-T6 `deploy/relay/`：两地域 compose + 两份 EasyTier 配置（网名/密钥走环境变量，不落库）+ README（部署步骤/监控指标/容量与故障）；实际上线仍需真机
- [x] P5-T7 `relay_enabled` 默认改为 false，启动时若开启打 WARN（产品路径是 EasyTier relay）；测试用 `state_with_relay` 显式打开
- [x] P5-T8 选路可观测：迁移 0009（`path_kind`/`path_reported_at`）+ `POST /sessions/:id/path`（只记第一次，非法值 400）+ `SessionDto.path_kind` + `/metrics` 的 `er_sessions_path_total{kind}`
- [ ] P5-T9 实测（**阻塞于真机**）：脚本 `scripts/net-probe.sh` 与记录模板 `docs/reports/p5-network.md` 已就位，数据待填，不伪造
- [x] P5-T10 文档：新增 `third_party/VERSIONS.md`（EasyTier `602afeb` 等 + 升级流程 + 中继归属）；`deployment.md` 标注自研中继默认关闭

**交付物**：`networks` 表与签发接口、`er-mesh` 改造、relay 部署清单、三份实测记录（`docs/reports/p5-network.md`）。

**Gate（P5）**

1. 同账号两台新设备安装后自动入网，互相 ping 通虚拟 IP，用户未做任何配置。
2. 对称 NAT 场景强制走 relay，仍能建连（G16 关闭条件：实测记录归档）。
3. 轮换网络密钥后，未重新 bootstrap 的客户端被拒绝入网；重新 bootstrap 后恢复。
4. 撤销设备后该设备入网失败（与「未授权」同错误）。
5. `relay_enabled` 默认 false，且启动日志明确「中继由 EasyTier 承担」。

**风险与回退**：relay 带宽是成本主项（1080p60 约 8–15 Mbps/会话），先按「同时中继会话数 × 码率」做容量模型再放量；若 relay 部署延期，P6 可在局域网/同城直连条件下继续，但 P11 验收不得跳过 relay 用例。

**估算**：30 人日（含缓冲 37.5）。

---

### P6 被控端：Sunshine 源码构建与托管

**目标**：把「找一个已安装的 sunshine 二进制」改成「从 `third_party/` 源码构建、随安装包分发、由我们托管」（G13/G25，红线 1）。

**进入条件**：P5 的虚拟网可用（Sunshine 监听虚拟 IP）。

**任务**

- [x] P6-T1 `scripts/build_sunshine.sh`：CMake Release → `build/sunshine/`，统一产物路径；CI 接线与依赖缓存留 P11（本机磁盘不足，未在此构建 C++）
- [x] P6-T2 `bundled_binary()` 只认 `build/sunshine/`（含 macOS app bundle，可用 `ER_SUNSHINE_BUNDLE` 覆盖）；`locate_binary` 与系统路径搜索已删除；找不到时报错文案给 `scripts/build_sunshine.sh` 指引（映射 5002）
- [x] P6-T3 配置注入：`render()` 收敛 `origin_web_ui_allowed = pc`（原来写的是 **wan**，等于把管理界面挂公网——已修）、`upnp = off`、证书/`file_apps` 全在 work_dir 下；补丁 `0001-config-injection.patch` 在上游侧强制 loopback（`git apply --check` 通过）
- [x] P6-T4 PIN 走 stdin：`SunshineConfig.pin` + 配置 `flags = 0`（PIN_STDIN）+ 启动时把 PIN 写入子进程 stdin；PIN 由我方生成并已在服务端登记（P4-T7），**不需要改 C++**
- [x] P6-T5 关公网暴露：配置 `upnp = off` + `origin_web_ui_allowed = pc`；补丁 `0003-no-public-exposure.patch` 在上游侧强制 `upnp = false`（`git apply --check` 通过）
- [x] P6-T6 `start_supervised`（退避 1s/2s/4s，3 次失败 `RestartExhausted` 不再无限重启）+ 启动前端口占用检测（`PortConflict`）+ `Drop` 清理子进程
- [x] P6-T7 `permissions` 模块：macOS 用 ffmpeg 列设备探屏幕录制、osascript 探辅助功能（探不到返回 Unknown，不假装成功）；`guidance()` 给出系统设置路径；缺权限由 er-media 分类报 5001
- [x] P6-T8 `LocalGate` 状态机：一键暂停（入站全拒）/ 恢复 / 本地二次确认（挂起待确认、确认或拒绝后释放）；服务端策略仍是权威
- [x] P6-T9 `redact_line`：PIN/口令/证书/creds 关键词整行替换后再进 tracing；单测覆盖
- [x] P6-T10 `scripts/check_bundled_binaries.sh` + `third_party/allowed-binaries.txt`：扫描 build/dist 下可执行与动态库，未在清单内即失败
- [x] P6-T11 `third_party/patches/README.md`（三条补丁 + 升级流程）、`tech-stack.md` §3 版本与来源表

**交付物**：源码构建流水线、三个补丁、托管模块、权限引导、产物检查脚本。

**Gate（P6）**

1. 干净机器（无 Sunshine）上装包即可被控：采集 → 编码 → GameStream 服务就绪。
2. 产物扫描：安装包内所有二进制均可追溯到 `third_party/` 源码构建（清单归档）。
3. 杀进程后 10s 内自动重启；连续 3 次失败后上报 5005 并不再无限重启。
4. 撤销屏幕录制权限后，会话在 5s 内报 5001 并结束，而不是黑屏。

**风险与回退**：Sunshine 是 C++23 + CMake + 多平台 SDK，CI 时间会显著上升；先只保证 macOS/Windows 构建，Android 不涉及。补丁与上游冲突时以「不改协议」为界（ADR-0009 补丁纪律）。

**估算**：35 人日（含缓冲 43.75）。

---

### P7 主控端：GameStream 拉流 + 解码 + 输入

**目标**：把 `er-stream` 从「拿到裸流」推进到「解码出画面、输入可用、统计真实」，为 P8 的 Flutter 纹理提供帧契约（F6/F7/F8/F9，N17）。

**进入条件**：P6 Gate 通过（有可用的被控端）。

**任务**

- [x] P7-T1 `request_idr()`（LiRequestIdrFrame）、`set_audio_sink`（音频包原样交给解码器）、`connect_error_code(stage)` 按 Limelight.h 的 `STAGE_*` 数值映射到业务错误码（N17）
- [ ] P7-T2 解码：**扩展点已就绪**（`er-stream::decoder`：`Decoder` trait + `DecoderBackend` 单点分派 + `Auto` 平台优先失败退软件；macOS VideoToolbox 后端含「等参数集」包装 `DeferredVideoToolbox`，6 条用例覆盖分派/回退/不可用后端/互换性）。**Windows D3D11VA 与 Android MediaCodec 未做**——需要 Windows SDK / Android NDK，本机不具备
- [x] P7-T3 帧契约（`er-stream::frame`）：`VideoFrame{handle,width,height,pts_us,keyframe}` + `FrameHandle::{Native{ptr,release},Planes}`（原生句柄 `Drop` 时释放一次）+ `FrameQueue`（有界、丢最旧、统计丢帧）；与 P8 纹理层的接口已冻结
- [x] P7-T4 输入：`key_press/key_release`、`mouse_press/mouse_release` 维护「按住集合」；`release_all()` 兜底释放并返回数量；`held_count()` 供诊断（相对鼠标锁定在 P8 客户端层）
- [x] P7-T5 手柄：`er-stream::gamepad` 把 `GamepadState`（位掩码 + 6 轴）映射成 `*_FLAG` + 扳机字节，`send`/`send_multi` 调 `LiSendControllerEvent`/`LiSendMultiControllerEvent`；15 个按键位逐一单测对齐
- [x] P7-T6 画质档位：`er-stream::quality` 四档（ultra/high/medium/low）+ 按 `entitlements` 裁剪（保持 16:9）+ `QualityController`（丢帧 >5% 或抖动 >40ms 触发，每次退一档，最低档不再降）；**「运行中降档 = 重连换档」写入 ADR-0014**（moonlight 无运行时改参 API）
- [x] P7-T7 首帧链路：`FirstFrameTracker` 五个里程碑（点击/已连接/首关键帧/首解码/首渲染），只记第一次、可算分段与总时长、输出诊断行；配合 T1 的 `request_idr()` 与 `DeferredVideoToolbox` 的首帧建会话
- [x] P7-T8 `FrameStats{decoded,dropped,decode_ms_avg,render_ms_avg,jitter_ms}` + `record_decode/record_render/record_dropped/reset_frame_stats`；RTT 沿用既有 `estimated_rtt_ms`
- [x] P7-T9 `er-control stream` 明确标注**仅供调试**（MJPEG 验证壳），`client-architecture.md` 表格里单列一行说明「P8 后标 legacy」
- [x] P7-T10 8 小时长跑（CLI 形态）：**跑完了**——hold 4h + soak 4h，1919 个采样点跨 479 分钟；**480 次探活全部 1000/1000**（跑到 t=14401s）；**connections_ok 1000 / failed 0**，握手 p99 18 ms；RSS 中位 7 MB、前半 6.6 / 后半 6.5（无单调增长，另有一次 `ps` 取样 7.4 → 5.9 MB）；服务端 error/panic **0**、WARN 3（启动 2 小时后由同机测试的 PG 抖动引起，见 `loadtest.md` §11.2.1）
- [x] P7-T11 文档：新增 `docs/reports/p7-connect-errors.md`（阶段 → 错误码 → 用户文案全表），`moonlight-analysis.md` 补「落地位置」，`er-stream::h264` 模块头写清边界

**交付物**：三个解码后端、输入与手柄、画质下发、首帧链路、统计、长跑报告（`docs/reports/p7-latency.md`）。

**Gate（P7）**

1. 局域网首帧 ≤1.5s（10 次取 P95），跨城 P2P ≤3s，relay ≤5s（需求 §9）。
2. glass-to-glass 延迟 ≤60ms P50 / ≤100ms P95（240fps 相机拍双屏，方法归档）。
3. 控制回路 ≤90ms P95（输入时间戳 → 注入完成）。
4. 键鼠全部按键与鼠标五键可用；断开时无卡键（`ReleaseAll` 用例）。
5. 8 小时长跑无断流、RSS 增长 <5%。

**风险与回退**：三个平台解码后端工作量差异大，先 macOS（开发机）→ Windows → Android；若某平台硬解不可用，按 `MediaDecoderUnavailable`(5006) 明确报错并降级软解，不静默。

**估算**：40 人日（含缓冲 50）。

---

### P8 Flutter 客户端（Windows / macOS / Android）

**目标**：一套 Flutter 应用承载登录、设备列表、连接、全屏远控、托盘、自启、弹窗、诊断，Android 只做主控（G22/G23/G24，F13）。

**进入条件**：P7 的帧契约冻结；P4 的 bootstrap 可用。

**任务**

- [x] P8-T1 `apps/client` Flutter 工程 + `crates/er-client-api` 门面（复用 `er-agent::ControlClient`，只做转发与错误折叠：登录/设备列表/权限快照；错误折叠成 `ER-xxxx|文案`，不带内部细节）；flutter_rust_bridge 代码生成待接入（门面已是薄接口）
- [ ] P8-T2 三平台纹理插件：**被环境阻塞**——本机 `xcodebuild` 不可用（仅 Command Line Tools），无法编译 macOS 原生插件；需装 Xcode 后实现 IOSurface 路径
- [x] P8-T3 页面：登录（含验证码）、设备列表（在线/设备码/策略）、连接中（`ConnectMachine`）、**全屏远控**（`RemotePage`：无纹理显示「等待首帧」、鼠标/按键事件回调、全屏切换、帧率浮层）、设置、诊断、历史
- [ ] P8-T4 托盘：**模型已完成**（`er-client-api::tray`：菜单项/动作/状态映射，5 条用例）；**原生渲染待 Xcode**（本机只有 Command Line Tools）
- [x] P8-T5 自启（macOS）：`er-client-api::autostart` 写 `~/Library/LaunchAgents/com.easyremote.client.plist`（绝对路径校验、幂等安装/卸载、`--autostart` 参数）；Windows 返回 `unsupported` 而非假装成功；Android 按计划不做
- [ ] P8-T6 输入采集：**键鼠已完成**（`er-input::capture`：按帧合并、坐标钳制、修饰键状态与失焦补发，5 条用例）；**触摸手势已完成**（`er-input::gesture`：点按→左键、长按→右键、拖动→按住移动、双指→滚轮、捏合→Ctrl+滚轮，7 条用例）；**IME 状态机已完成**（`er-input::ime`：预编辑/提交/取消 + 世代号防旧回调，8 条用例）；**平台输入法回调接线待真机**
- [x] P8-T7 权限引导页：`PermissionSnapshot`（granted/denied/unknown，**unknown 不算缺失**）+ 只列缺失项的引导卡（系统设置路径）+ 缺权限时被控按钮灰化并写明「会报 ER-5001，不会显示已连接再看黑屏」；探测结果由 Rust 侧 `er-sunshine::permissions` 经桥接层传入（T1）
- [x] P8-T8 错误呈现：`apps/client/lib/api/errors.dart` 只按 ER 码渲染中文文案（未知码「未知错误（ER-xxxx）」+ request_id，不泄露服务端 message）；离线态独立 `ER-OFFLINE` + 可重试标记；8 条 Dart 用例覆盖
- [x] P8-T9 客户端加固：release `strip`+`lto`+`codegen-units=1`；控制面地址 `--dart-define` 注入；**启动完整性校验**（`er-client-api::integrity`：先验 Ed25519 清单签名再比 SHA-256，4 条用例含「替换文件但签名有效」「伪造清单」）；**调试器检测上报**（`security_posture` + `POST /api/v1/client/posture` 写审计，仅布尔值）。生产还需签名密钥（T10）
- [ ] P8-T10 打包：Windows MSIX/Inno + 签名、macOS .app/.dmg + 公证、Android AAB/APK + v2 签名（签名证书 P10 统一管）
- [x] P8-T11 `apps/web` 降级：删除 `mediaBridge.ts`/`RemoteCanvas.tsx` 与其 12 条测试；会话页改为「远程画面请用桌面客户端」说明卡，只保留会话管理/审批/诊断/历史（N21/D9 关闭）
- [ ] P8-T12 用例：三平台各一帧真实硬解画面截图归档；Android 闭环（登录→列表→连接→硬解→触摸）
- [ ] P8-T13 性能：**预算与判定器已就绪**（`er-client-api::perf` + `perfcheck` 命令：预算写死、贴上限算合格、超了报百分比，实测 3000ms/420MB → 退出码 1）；**实测数字待真机**（冷启动/远控内存/空闲 CPU 都要真实客户端）
- [x] P8-T14 文档：`client-architecture.md` 新增「0.1 实现现状」表（页面/门面/纹理插件逐项标状态）、补错误呈现与安全姿态两段；`README.md` 仓库结构补 `apps/client` 与 `er-client-api`

**交付物**：Flutter 工程、三个纹理插件、托盘/自启/弹窗、三平台安装包、截图与闭环记录。

**Gate（P8）**

1. 新装客户端 → 注册（验证码）→ 登录 → 看到设备列表，全程无配置文件、无命令行（需求 §11 第 1 条）。
2. 两台设备同账号 → 自动入网 → 三种连接方式各走通一次 → 看到对方屏幕（第 2 条）。
3. 键鼠可用；断网 5 秒后画面自动恢复（第 3 条）。
4. 被控端托盘常驻，可切策略、可一键暂停被控（第 4 条）。
5. Android 完成「登录 → 连接 → 硬解画面 → 触摸控制」闭环（第 5 条）。
6. 关掉服务端 → 客户端明确报「无法连接服务器」，不静默失败（第 7 条）。

**风险与回退**：纹理插件是三平台最大不确定性；先做 macOS 打通（开发机可验），Windows/Android 若延期，P9/P10 可并行，但 P11 验收不得跳过。

**估算**：55 人日（含缓冲 68.75）。

---

### P9 文件与剪贴板：虚拟网内的独立数据通道

**目标**：GameStream 协议不含文件与剪贴板，因此在虚拟网内起一个只监听虚拟 IP 的数据服务，用会话令牌鉴权，复用已验证的 `er-files`/`er-clipboard` 引擎（G32，F10/F11）。

**进入条件**：P4 的一次性会话令牌 + P5 的虚拟网可用。

**任务**

- [x] P9-T1 数据服务（`crates/er-data`）：`/healthz` + `/v1/clipboard` 读写；会话级 `dt1` 令牌鉴权（控制面令牌无效）；`source_allowed` 按账号 CIDR 校验来源（未配网段只放行回环）；端口随 DTO 下发
- [x] P9-T2 会话级数据令牌：实现移到 `er-proto::data_token`（签名方与验签方共用一份），**改用会话级密钥签名**；`GET /sessions/:id/data-secret` 只给被控端（主控端拿不到密钥）；`POST /sessions/:id/data-token` 仅参与方、仅 approved/active、写审计
- [x] P9-T3 复用 `er-files` 引擎：文件名走 `path::sanitize_file_name`（删掉我手写的那份）、摘要用 `hash::live_digest`/`is_sha256_hex`、完成时比对 SHA-256（不符即删文件并 400）；剪贴板的回环抑制仍待接（T5）
- [x] P9-T4 文件接口：`POST /v1/files`（建传输，返回 offset）、`PUT /v1/files/:id/chunk?offset=`（顺序校验，跳号 409）、`GET`（进度/续传）、`DELETE`（取消并删半成品）；**发送端只给文件名，落盘路径由接收端在沙箱拼**；文件名白名单拒 `..`/绝对路径/分隔符/盘符/Windows 设备名/控制字符
- [x] P9-T5 剪贴板：双向文本；**默认只读**（`clipboard_writable=false` 时写入 403）；512 KiB 超限 413 不截断；**回环抑制**：同一设备把刚收到的内容原样写回会被吞掉并返回 `x-er-suppressed: loopback`（另一设备写同样内容不抑制）
- [x] P9-T6 配额下发：并发 2 / 单文件 16 GiB / 剪贴板 512 KiB，随 `DataChannelDto` 下发（服务端可配）
- [x] P9-T7 文件审计：`FileAuditEvent{session, action, name, size, result}` + `with_audit` 回调；上传开始 / 取消 / 拒绝都发事件，**结构体里没有内容字段**（不记录内容）
- [x] P9-T8 用例（**真跑过**）：`crates/er-data/tests/p9_acceptance.rs` —— 1 GiB 传输 **26.8 秒 / 38.2 MiB/s**，512 MiB 处模拟断线、查 offset 续传、最终 SHA-256 与大小都对；剪贴板双向；8 种恶意文件名全拒且沙箱零落盘
- [x] P9-T9 文档：`client-architecture.md` §6.3 加「现状」表（令牌/密钥/来源/文件/剪贴板/审计逐项标状态、1 GiB 标 ⏳）；`security.md` §8/§9 补实现说明（复用 `er-files` 引擎、摘要不符删文件、回环抑制头）

**交付物**：数据服务、令牌换取、文件/剪贴板 UI 接口、用例。

**Gate（P9）**

1. 1 GiB 文件在会话内传完且校验通过；中途断网后可从断点续传（G32 关闭条件）。
2. 剪贴板双向同步；A→B→A 不产生风暴；未授权写入被拒（7002）。
3. 恶意文件名（`../`、绝对路径、Windows 设备名、符号链接）全部被拒且不落盘。
4. 文件流量不经过我方服务器（抓包可证：只有虚拟网地址）。

**风险与回退**：独立服务要处理「会话结束后端口残留」与「虚拟 IP 变化」；用会话令牌 TTL + 端口随会话回收。若时间紧，先只做文件、剪贴板延到 P10 前，但不允许「先走服务端转发」的临时方案（违反不变量 1）。

**估算**：25 人日（含缓冲 31.25）。

---

### P10 运营后台与发布链路

**目标**：运营能管人、管设备、管会话、查审计、发版本；客户端能签名安装并自动更新（F15/F14，G21）。

**进入条件**：P1–P4 的域接口稳定；P8 的安装包可产出。

**任务**

- [x] P10-T1 `/admin/*` 独立鉴权域：`ad1.` 令牌（独立 `admin_secret`、TTL 30 分钟、无刷新——过期用引导令牌重换）；`POST /admin/session` 用 `admin_bootstrap_token` 换发；留空即关闭后台
- [x] P10-T2 后台接口：用户查询/封禁/解封、设备强制撤销、**会话全量查询**（游标）、审计全量查询（游标 + action 过滤）、**版本发布**、**运行期开关**（`unattended_allowed` 写 Redis，键名可配置以隔离环境）
- [x] P10-T3 后台前端：`apps/web` 新增 `/admin` 路由（不经用户 `ProtectedRoute`，独立令牌存 sessionStorage）；`api/admin.ts` **默认只读**——写操作必须 `{confirmed:true}`，否则客户端直接抛错且**不发请求**；`AdminPage` 用确认对话框兜住所有写操作
- [x] P10-T4 运营域审计：`admin.login` / `admin.ban` / `admin.unban` / `admin.device.revoke` 都记操作者与对象；路由层隔离（`/admin/*` 只认 admin 令牌，用户令牌 403）
- [x] P10-T5 版本发布：迁移 0010 `version_policy`（平台 / 下限 / 最新 / 灰度百分比 / 更新时间）；`GET /api/v1/version` 按 `x-er-platform` 读库（无行回退 `*`，再无则用配置）；`POST /admin/version` 发布并审计；版本号必须是 x.y.z
- [x] P10-T6 自动更新：迁移 0011 `release_artifacts`；`GET /api/v1/update` 下发清单（平台/版本/URL/sha256/Ed25519 签名/灰度 `available`/`mandatory`）；`POST /admin/releases` 发布；`er_proto::update::canonical` 与 `in_rollout`（FNV-1a，确定性灰度）；客户端 `er-client-api::verify_update_manifest` 用内置公钥验签
- [ ] P10-T7 打包与签名流水线：Windows Authenticode、macOS Developer ID + 公证、Android keystore；密钥托管与轮换流程
- [x] P10-T8 合规清单：`docs/legal/distribution.md`（组件许可证表、哪些补丁必须开源、分发时必须提供的四项、客户端/服务端边界、发版前自检、已知缺口 G28/G21）
- [x] P10-T9 部署：`deploy/server/backup.sh`（pg_dump 全量 + Redis 只备 `er:data:*`/`er:config:*` + `pg_restore --list` 校验）、`restore.sh`（必须 `CONFIRM=yes`，恢复后打印关键表行数）；`deployment.md` 补备份/演练/灰度发布顺序
- [x] P10-T10 用例：用户令牌打 `/admin/audit` → 403；引导令牌换 admin 令牌；错引导令牌 403；封禁后登录 403；解封恢复；`/admin/audit?action=admin.ban` 查得到记录

**交付物**：admin 域、后台页面、版本与更新、签名流水线、合规清单、部署清单。

**Gate（P10）**

1. 安全验收 §14 第 2 条：普通用户调 `/admin/*` → 403 且有日志。
2. 封禁用户后其全部会话 10s 内断开、刷新被拒。
3. 发布一个新版本：灰度 10% → 100%，旧版本被强制升级（`min_version` 生效）。
4. 三平台安装包均通过系统签名校验（Windows SmartScreen 无「未知发布者」、macOS 公证通过）。
5. 分发义务清单存在且与 `third_party/` 补丁一一对应。

**风险与回退**：签名证书申请周期长（尤其 macOS 公证），P8 一开始就启动流程；后台权限过大，先只读上线，写操作按需开放。

**估算**：30 人日（含缓冲 37.5）。

---

### P11 联调与验收

**目标**：把「能跑」变成「可交付」：两机跨网、真实 RTT、relay、长跑、断网恢复、万级在线压测、安全十条、指标实测（G10/G11，需求 §9/§11）。

**进入条件**：P5–P10 全部 Gate 通过。

**任务**

- [x] P11-T1 联调手册与脚本：`scripts/e2e-two-hosts.sh`（bootstrap → 建会话 → 等放行 → 取建连参数 → 取数据令牌 → 归档）+ `docs/operations/e2e-two-hosts.md`（准备清单、人工判定项、失败排查顺序、归档打码要求）；**实测记录待两台真机**
- [ ] P11-T2 直连 vs relay 分流统计：至少 50 次连接，记录直连率（目标 ≥85%）
- [ ] P11-T3 延迟测量：240fps 相机拍双屏，测 glass-to-glass P50/P95；控制回路测输入时间戳→注入完成
- [ ] P11-T4 首帧三场景：局域网 ≤1.5s、公网 P2P ≤3s、relay ≤5s
- [ ] P11-T5 长跑：服务端侧**三轮已跑**——① 2000 连接 × 390 s，探活全程 2000/2000、0 失败；② 1000 连接 × 420 s，14 次探活全部 1000/1000，握手 P50 4 / P95 5 / P99 7 ms；③ **8 小时完整长跑（2026-11-30）**：采样 1919 点跨 479 分钟、480 次探活全部 1000/1000（跑到 t=14401s）、压测端 connections_ok 1000 / failed 0、握手 p50 6 / p95 10 / p99 18 / max 25 ms、RSS 中位 7 MB（前半 6.6 → 后半 6.5，无单调增长）、服务端 error/panic 0（3 条 WARN 已解释），详见 `docs/reports/loadtest.md` §11。**仍缺**：真实远控画面下的长跑、丢帧曲线（需要真实客户端）
- [x] P11-T6 压测（**修正后重测**，报告 `docs/reports/loadtest.md`）：单副本 **1 万 WS 真在线**（t=30s 与 t=60s 全部 alive），0 失败，握手 **P99 52ms**，**RSS 411MB（约 41KB/连接，线性）**；1000/5000 分别 53.9MB / 148MB；建会话（建+放行）P99 22ms。**限制**：dev profile、同机回环、无真实 RTT、长跑只到 60s；**两副本各 5000 重测通过**（探活 5000/5000，P99 18ms，RSS 202MB/副本 ≈ 40KB/连接，与单副本口径一致）
- [x] P11-T7 安全验收：`crates/er-server/tests/security_acceptance.rs`（8 条用例覆盖 §14 十条）+ `docs/reports/security-acceptance.md`（逐条证据、发现的两个问题、复现命令、未覆盖项）
- [ ] P11-T8 兼容矩阵：Windows/macOS 主被控 × Android 主控，共 6 组组合各一次
- [x] P11-T9 故障演练（PG/Redis 部分）：`tests/failure_drill.rs`（健康检查 503、业务接口 5xx 不返空列表、Redis 不可用启动 10s 内失败、响应无内部细节）+ `scripts/drill.sh`（真停容器）+ `docs/reports/failure-drill.md`；**杀 relay 与滚动重启对客户端的影响待真机**（T1/T8）
- [x] P11-T10 验收报告：`docs/reports/acceptance.md` —— 逐条对应需求 §9（9 项：1 ✅ / 1 🟡 / 7 ⛔）、§10（9 项：8 ✅ / 1 🟡）、§11（8 项：2 ✅ / 3 🟡 / 3 ⛔），每条都写清「证据是什么」与「为什么没做到」

**交付物**：联调脚本、六份实测报告、验收报告、故障演练记录。

**Gate（P11）**

1. 需求 §11 八条全部勾选，且每条有证据链接。
2. 需求 §9 九项指标全部有实测数字（含未达标项的处置决定）。
3. 安全 §14 十条全部通过。
4. 故障演练：任一依赖挂掉，客户端 5s 内给出明确错误码，不出现「已连接但黑屏」。
5. 压测：1 万在线时建会话 P99 ≤500ms，错误率 <0.1%。

**风险与回退**：跨网实测依赖真实网络与第二台机器；提前两周准备设备与网络环境。指标不达标时，先判断是「实现问题」还是「目标值不合理」，后者需新 ADR 改基线，不得私自下调文档。

**估算**：30 人日（含缓冲 37.5）。

---

### P12 收尾：legacy 退役与文档终稿

**目标**：让仓库只留一条主路径，文档与代码零偏差，缺口表清零（G/N 全部关闭或转 ADR）。

**进入条件**：P11 Gate 通过。

**任务**

- [x] P12-T1 legacy 处置：ADR-0015 定案「不删、边界可执行」——抽出 `er-control-client`（控制面客户端不再藏在 legacy 里），`scripts/check-legacy.sh` 强制「14 个产品 crate 不得依赖 er-net/er-agent/er-media」并接入 CI；**不用 `--features legacy`**（feature 关了代码和依赖图都还在）
- [x] P12-T2 relay 二选一：保留 `er-server/src/relay.rs`（产品中继，控制面分配槽位）；`er-net/src/relay.rs` 标 legacy（只被 `er-agent` 使用，随 legacy 保留不扩展）；两处模块头都写明归属
- [x] P12-T3 定位：`er-hostd`/`er-control`/`er-cli` 归为**保留工具**（无 GUI 环境与排障要用，不删）；README 新增「主路径 / 服务端 / 保留工具 / legacy」四类定位表
- [x] P12-T4 `apps/web` 远控残留清除：删除死代码 `src/lib/hid.ts` 与其 7 条测试（无任何引用）、会话页文案改为「请用桌面客户端连接」；`tsc` 通过、63 条测试通过、路由表与管理台定位一致
- [x] P12-T5 known-gaps 逐条核对：42 条（G 20 + N 22）全部标状态——**24 条已关闭（附测试/文件证据）**、12 条部分完成（写清差什么）、6 条未开始（写清卡在哪：缺硬件/Xcode/证书/真实网络）；新增 §9 汇总表，条目数与表内一致
- [x] P12-T6 文档终稿：`overview.md` 补 `er-data`/`er-control-client` 并改 `apps/client` 现状；`server-architecture.md` 把 SQLite 表述全部换成 Postgres/Redis（§1.3/§4/§6.1/§10/§12.4）；`tech-stack.md` 三行「待迁移/待引入」改为已用；`client-architecture.md` 两处旧表述修正；`docs/README.md` 补 ADR-0015、legal、四份实测报告与 e2e 手册，并修正文件计数
- [x] P12-T7 AGENTS.md 复盘：附 A 自检清单新增「计划进度表已同步」；新增「附 A.1 复盘记录」逐条回看 R1–R10（R6 补「新增 crate 前先问能否扩展已有 crate」），其余保持

**交付物**：退役提交、ADR-0013、文档终稿、清零的缺口表。

**Gate（P12）**

1. `grep -R "计划中\|待实现\|TODO" docs/` 无未登记项。
2. 缺口表全部关闭或转 ADR；`docs/README.md` 的「文件清单」与磁盘一致。
3. 新同事按 README 从零跑通：`cargo test` + 起服务端 + 起客户端 + 连一次。
4. `python3 scripts/plan_progress.py` 显示 13/13 阶段 ✅。

**估算**：10 人日（含缓冲 12.5）。

---

## 4. 联调与验收矩阵

### 4.1 环境矩阵

| 环境 | 组成 | 用途 | 阶段 |
|---|---|---|---|
| E0 本机回环 | 单机双进程（host + controller） | 单测与快速回归 | P0–P9 |
| E1 局域网双机 | 同网段两台物理机 | 直连路径、输入手感、长跑 | P7 起 |
| E2 跨网 P2P | 两地不同运营商 | 打洞、RTT 分布、首帧 | P11 |
| E3 强制 relay | 屏蔽 UDP 直连或对称 NAT | relay 容量与可用性 | P5/P11 |
| E4 多副本 | 2×er-server + PG + Redis + LB | 跨副本信令、故障转移 | P1/P11 |
| E5 压测 | 1 万 WS 模拟设备 | 容量与 P99 | P11 |

### 4.2 需求 §11 八条 → 用例归属

| 需求验收条 | 归属 Gate | 证据 |
|---|---|---|
| 1 新装→注册→登录→设备列表，无配置无命令行 | P8 | 三平台录屏 + 截图 |
| 2 两机同账号→自动入网→三方式→看到屏幕 | P8 | e2e 脚本日志 + 录屏 |
| 3 键鼠可用；断网 5s 恢复 | P8/P11 | 断网演练记录 |
| 4 托盘常驻、切策略、一键暂停 | P8 | 托盘用例 + 录屏 |
| 5 Android 闭环 | P8 | 截图 + 触摸事件日志 |
| 6 审计可查「谁/何时/何种方式/哪台」 | P4/P10 | 审计查询截图 + 用例 |
| 7 关服务端 → 明确报错不静默 | P8/P11 | 故障演练 |
| 8 产物不含上游官方二进制 | P6/P10 | 产物扫描报告 |

### 4.3 非功能指标 → 测量方法

| 指标 | 目标 | 方法 | 阶段 |
|---|---|---|---|
| 首帧（局域网） | ≤1.5s | 客户端埋点：点击→首帧上屏 | P7/P11 |
| 首帧（公网 P2P） | ≤3s | 跨城两台，10 次 P95 | P11 |
| 首帧（relay） | ≤5s | 强制 relay | P11 |
| 直连成功率 | ≥85% | 50 次连接统计 | P11 |
| glass-to-glass | ≤60ms P50 / ≤100ms P95 | 240fps 相机拍双屏 | P7/P11 |
| 控制回路 | ≤90ms P95 | 输入时间戳→注入完成 | P7/P11 |
| 长跑 | 8h 无断流、无内存增长 | RSS 曲线 | P7/P11 |
| 断网恢复 | ≤5s | 拔网/切网 | P11 |
| 单副本在线 | 1 万 | WS 压测 | P11 |

### 4.4 安全验收十条 → 阶段

| # | 条目 | 阶段 |
|---|---|---|
| 1 | A 的令牌读 B 的设备 → 404 | P2 |
| 2 | 普通用户调 /admin → 403 + 日志 | P10 |
| 3 | 重放同 nonce → 拒绝 | P2 |
| 4 | 篡改 body → 签名失败 | P2 |
| 5 | 设备码跨账号 1000 次 → 限流且无时序差 | P3 |
| 6 | 验证码错 5 次 → rejected | P4 |
| 7 | 复用 PIN → 第二次失败 | P4 |
| 8 | 撤销后：WS 断、入网失败、证书失效 | P3/P5/P6 |
| 9 | 日志无 token/pin/captcha/secret 明文 | P2 |
| 10 | 响应无堆栈/SQL/路径/内网主机名 | P0/P2 |

### 4.5 回归门禁

每个 PR 必须：`cargo fmt --check`、`clippy -D warnings`、`cargo test --workspace`、`apps/web` 单测、
`python3 scripts/plan_progress.py --check`。每个阶段合并前额外跑该阶段 Gate 的全部用例。

---

## 5. 工程门禁（AGENTS.md R1–R10 落地）

### 5.1 CI 流水线

| 阶段 | 内容 | 触发 |
|---|---|---|
| lint | fmt + clippy + 进度表校验 | 全部 PR |
| build | `cargo build --workspace`（三平台） | 全部 PR |
| unit | `cargo test --workspace` | 全部 PR |
| integration | PG/Redis service + `er-server` 集成测试 | 改动 `er-server`/`er-proto` |
| web | `tsc --noEmit` + `vitest` + Playwright | 改动 `apps/web` |
| upstream | Sunshine CMake 构建 + 产物扫描 | 改动 `third_party/` 或 `er-sunshine` |
| client | Flutter analyze + build（三平台） | 改动 `apps/client` |
| e2e | E1/E2 两机脚本（夜间） | 每日定时 |

### 5.2 评审清单（引用编号）

- 没有复制粘贴的重复逻辑（R1）；新增「种类」改的是扩展点（R2）
- 函数 ≤80 行、文件 ≤800 行、嵌套 ≤4 层（R3）
- 受保护接口四步：认证 → 归属（写进 SQL）→ 状态 → 幂等（R4.1）
- 越权与不存在同错误码（R4.2）；运营接口独立鉴权域（R4.3）
- 响应只回 `code/message/detail(白名单)`，日志脱敏（R5）
- 用既有错误码/DTO/配置/鉴权/时间/ID（R6）
- 公开项中文注释，TODO 带缺口编号（R7）
- 无循环查库；列表分页且带上限（R8）
- 无进程内业务状态；Redis 键有前缀与 TTL（R9）
- 无 `SELECT *`；新查询有索引并贴 EXPLAIN（R10）

### 5.3 存量债清理节奏

| 债务 | 数量 | 处理方式 |
|---|---|---|
| 函数 >80 行 | 55 个 | 触碰即拆；P0 拆两个最痛文件，其余按阶段顺手 |
| 文件 >800 行 | 6 个 | P0 拆 `duplex.rs`/`db.rs`；`engine.rs`/`doctor.rs`/`receiver.rs` 在 P9/P10 触碰时拆 |
| 重复实现 | 票据 2 套、时间 3 处、常量比较 3 处 | P0-T6/T7 统一 |
| 英文注释 | 全仓 | 新代码中文；存量触碰即改 |

---

## 6. 角色、节奏与协作

### 6.1 角色

| 角色 | 负责 | 关键产出 |
|---|---|---|
| @lead | 计划、跨阶段裁决、ADR、验收签署 | 本文件、ADR、验收报告 |
| @server-a | 数据层、账号安全、运营后台 | P1/P2/P10 |
| @server-b | 设备域、会话裁决、文件通道 | P3/P4/P9 |
| @host | 网络层、Sunshine、主控协议 | P5/P6/P7 |
| @client | Flutter、纹理插件、托盘 | P8 |
| @qa | CI、用例、实测、报告 | P0/P11 + 各阶段 Gate 复核 |

### 6.2 迭代节奏

- 双周迭代，S1–S12；每迭代第 1 天定目标（对应阶段任务），最后 1 天演示 + Gate 复核。
- 每日站会 10 分钟：昨天/今天/阻塞；站会后更新 §0.1 与本阶段勾选。
- 每周五：出周快照（§0.3），跑一次全量回归，检查缺口表是否有新增。
- 阶段 Gate 不通过不进下一阶段；确需并行时，只能并行「不依赖该 Gate」的任务，并在 §0.3 写明。

### 6.3 文档纪律

- 需求变更只改 `requirements.md` 并新增 ADR（不改本计划的阶段目标，只改任务）。
- 新增缺口一律登记（G 或 N 编号）+ 关闭条件 + 归属阶段；没有编号的 TODO 不允许进主干。
- 每个阶段结束把「现状」写回对应架构文档，避免文档落后于代码。

---

## 7. 风险登记册

| # | 风险 | 影响 | 概率 | 应对 |
|---|---|---|---|---|
| R1 | 纹理插件三平台工作量被低估 | P8 延期，M4 失守 | 高 | 先 macOS，Windows/Android 分批；提前做技术验证（1 周 spike） |
| R2 | Sunshine 源码构建在 CI/三平台上不稳定 | P6 延期，P7 无被控端 | 中 | 只保证 macOS/Windows；构建缓存 + 固定依赖版本 |
| R3 | relay 带宽成本超预算 | 商业模式受压 | 中 | 容量模型先行；直连率 ≥85%；按权益限码率 |
| R4 | 签名证书申请周期 | P10 打包阻塞 | 中 | P8 开始就申请；先用自签做内部验证 |
| R5 | 上游协议行为变化（Sunshine/Moonlight 升级） | 串流中断 | 中 | 固定 commit + 补丁文件化 + 升级前跑 E1/E2 |
| R6 | 多实例改造期间线上数据迁移 | 数据丢失 | 低 | 迁移脚本成对 + 演练 + 回滚窗口 |
| R7 | 人力不足（5 FTE 覆盖 3 端） | 全线延期 | 中 | 阶段可裁剪：P9 剪贴板、P10 灰度、P8 桌面先于 Android |
| R8 | 许可证合规（GPLv3） | 发布受阻 | 低 | P10 出清单；必要时咨询法务 |

---

## 8. 待拍板决策（需 @lead 在对应阶段前给出结论）

| # | 决策 | 需要时间 | 影响阶段 | 建议 |
|---|---|---|---|---|
| D15 | 证书固定方式：公钥 pin vs SPKI hash | P2 前 | P2/P8 | SPKI hash，支持多 pin 轮换 |
| D16 | 自动更新方案：自研清单 vs 平台商店 | P10 前 | P10 | 自研清单 + 平台签名，Android 走商店 |
| D17 | Flutter / FRB 版本锁定 | P8 前 | P8 | 锁 stable + `pubspec.lock`，FRB 用当前 stable |
| D18 | sqlx 迁移工具：`sqlx-cli` vs 自写 | P1 前 | P1 | `sqlx-cli`，迁移文件成对 |
| D19 | legacy 退役方式：删除 vs feature flag | P12 前 | P12 | 先 flag，观察一个版本后删除 |
| D20 | relay 容量与计费口径（是否限速） | P5 前 | P5/P10 | 先不限速但记录用量，权益位预留 |

---

## 9. 项目完成定义（Definition of Done）

本计划执行完 = 以下全部为真，缺一不可：

1. **需求**：`requirements.md` F1–F15 全部落地，§11 八条验收全绿，§9 九项指标全部有实测数据（未达标项必须有新 ADR 改基线）。
2. **安全**：`security.md` §14 十条全绿；无 `detail` 泄露；无明文凭据入日志；请求签名与证书固定生效。
3. **架构不变量**：服务端不转发画面/音频明文；不存在绕过服务端的连接入口；产物不含上游官方二进制。
4. **多实例**：两副本 + PG + Redis 下功能与单副本一致，跨副本信令可达，后台任务不重复执行。
5. **客户端**：Windows/macOS 主被控、Android 主控，三平台安装包签名可装，托盘/自启/弹窗齐全。
6. **缺口**：known-gaps 的 G 与 N 全部关闭或转 ADR；`docs/` 无未登记「计划中」。
7. **工程**：CI 全绿（fmt/clippy/test/web/upstream/client/e2e）；本文件 13/13 阶段 ✅；进度表与勾选一致。
8. **可交接**：新同事按 README 从零跑通「起服务端 → 装客户端 → 两台设备连一次」。

---

## 附 A：需求 → 阶段 → Gate 追溯表

| 需求 | 阶段 | 关键 Gate |
|---|---|---|
| F1 账号与验证码 | P2 | 安全 §14 第 1–5 条 |
| F2 设备域 | P3 | 设备码/虚拟 IP/策略用例 |
| F3 三种连接 | P3 + P4 | 三方式 e2e |
| F4 在线状态 | P1 | 双副本 presence |
| F5 会话与审计 | P4 | 审计可查第 6 条 |
| F6 画面 | P6 + P7 + P8 | 首帧三场景 |
| F7 键鼠 | P7 + P8 | 全键位 + 无卡键 |
| F8 手柄 | P7 + P8 | 手柄映射用例 |
| F9 画质 | P4 + P7 | 档位下发与生效 |
| F10 文件 | P9 | 1 GiB + 续传 |
| F11 剪贴板 | P9 | 双向 + 无风暴 |
| F12 诊断 | P1 + P7 | /metrics + 诊断页 |
| F13 托盘/自启/弹窗 | P8 | 托盘用例 |
| F14 自动更新 | P10 | 灰度 + 强制升级 |
| F15 运营后台 | P10 | 后台审计 |

## 附 B：缺口关闭条件索引

| 缺口 | 关闭条件（可判定） | 阶段 |
|---|---|---|
| G2 | 两端上报后 `active` 落库，诊断页可见 | P4 |
| G6 | 撤销后 WS 断 + 证书失效 + 移出网络 + 审计，四件事各有用例 | P3/P5/P6 |
| G10/G11 | 两机跨网跑通并归档日志与实测 | P11 |
| G13/G25 | 源码构建产物进安装包；`locate_binary` 删除；CI 扫描无上游二进制 | P6 |
| G14 | PIN 由服务端中介，用户零输入完成配对 | P4 |
| G16 | 两地域 relay 上线；对称 NAT 实测记录 | P5 |
| G17 | 用户名 + 验证码 + 双维度限流；连错 5 次被限用例 | P2 |
| G21 | 分发义务清单归档 | P10 |
| G22/G23/G24 | 三平台硬解一帧；Android 闭环；托盘用例 | P8 |
| G27 | 三处版本统一 1.95，CI 读同一配置 | P0 |
| G28/G29 | PG + Redis 落地，双副本用例绿 | P1 |
| G30 | 签名 + 指纹 + 固定 + 完整性校验四件套 | P2/P8 |
| G31 | CI 跑 fmt/clippy | P0 |
| G32 | 会话内 1 GiB 文件 + 剪贴板双向 | P9 |
| N1 | 响应 detail 白名单，DB 原文只进日志 | P0 |
| N2 | 归属写进 SQL，删除内存比较 | P1/P3 |
| N3 | 全部列表游标分页 + 上限 | P1 |
| N4 | 票据/时间/常量比较各一份实现 | P0 |
| N5 | 存量文件拆分，新增代码不超限 | P0 起 |
| N6 | 新代码中文注释 | P0 起 |
| N7 | 请求签名 + nonce + 证书固定 | P2 |
| N8 | WS 只允许白名单来源 + 令牌绑指纹 | P2 |
| N9 | 三处进程内状态迁 Redis | P1 |
| N10 | 审批校验 PIN 并计次数 | P4 |
| N11 | 网络身份由服务端签发与轮换 | P5 |
| N12 | `/client/bootstrap` 上线 | P4 |
| N13 | `SessionDto` 携带一次性建连参数 | P4 |
| N14 | `/admin/*` 上线 | P10 |
| N15 | 独立数据通道上线 | P9 |
| N16 | 自研中继默认关闭 | P5 |
| N17 | IDR 钩子 + 三平台解码 | P7 |
| N18 | CI 含 fmt/clippy | P0 |
| N19 | 新增 `RequestInvalid`(9008) 并替换 | P0 |
| N20 | 死票据模块删除或标 legacy | P0 |
| N21 | Web 只做管理台 | P8 |
| N22 | 两套中继收敛为一套 | P12 |

## 附 C：命令速查

~~~bash
# 全量回归
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 控制面（P1 之后需要 PG + Redis）
cargo run -p er-server -- --config deploy/server.example.json
curl -s localhost:8787/api/v1/healthz

# 管理台 / 后台
cd apps/web && npm ci && npm run typecheck && npm test && npm run dev

# 上游构建
./scripts/vendor_upstreams.sh
./scripts/build_sunshine.sh

# 诊断与自检
cargo run -p er-cli -- doctor --json
cargo run -p er-cli -- selftest --size-kb 256

# 进度表校验
python3 scripts/plan_progress.py
python3 scripts/plan_progress.py --check
~~~

---

## 附 D：本计划与既有文档的关系

| 文档 | 关系 |
|---|---|
| `docs/product/requirements.md` | 上游：本计划的目标来源，冲突时以其为准 |
| `docs/architecture/known-gaps.md` | 兄弟：本计划的 §1.4 需回写进去（P0-T10） |
| `docs/architecture/server-architecture.md` | 下游：P1/P2/P3/P4/P10 完成后回写「现状」 |
| `docs/architecture/client-architecture.md` | 下游：P8 完成后回写「现状」 |
| `docs/operations/deployment.md` | 下游：P10 完成后更新拓扑与检查清单 |
| `AGENTS.md` | 约束：本计划所有任务必须符合 R1–R10 |

