# V2.0 验收报告（P11-T10）

> 对应 [requirements.md](../product/requirements.md) 的 §9（非功能指标）、§10（安全要求）、
> §11（发布验收清单）。**本报告不含任何未实测的数字**：没有数据的地方写「待真机」，
> 不估算、不引用别处的旧数字。
>
> 判定口径：
> - ✅ **已验证**：有可复现的命令或测试函数作为证据；
> - 🟡 **部分**：机制已实现且有测试，但缺真机/真网络才能确认端到端；
> - ⛔ **未做**：本机环境（无 Xcode、无第二台设备、无签名证书）无法完成。

---

## 一、§9 非功能指标

| 指标 | 目标 | 现状 | 证据 | 判定 |
|---|---|---|---|---|
| 首帧（局域网） | ≤ 1.5 s | 未测 | 需要真实客户端渲染与第二台设备 | ⛔ |
| 首帧（公网 P2P） | ≤ 3 s | 未测 | 需要跨城两台设备 | ⛔ |
| 首帧（中继） | ≤ 5 s | 未测 | 需要强制 relay + 真实客户端 | ⛔ |
| 直连成功率 | ≥ 85% | 未测 | 需要 ≥50 次真实连接（P11-T2） | ⛔ |
| glass-to-glass 延迟 | P50 ≤ 60 ms / P95 ≤ 100 ms | 未测 | 需要 240fps 相机拍双屏 | ⛔ |
| 控制回路延迟 | P95 ≤ 90 ms | 未测 | 需要真实输入链路 | ⛔ |
| 长跑稳定 | 8 小时无断流、无内存增长 | **服务端侧 8 小时已跑完**：采样 1919 点跨 479 分钟、480 次探活全部 1000/1000（跑到 t=14401s）、压测端 connections_ok 1000 / failed 0、握手 p50 6 / p95 10 / p99 18 ms、RSS 中位 7 MB（前半 6.6 → 后半 6.5，无单调增长）、error/panic 0 | [loadtest.md](loadtest.md) §11 | 🟡 |
| 断网恢复 | ≤ 5 s | 未测 | 需要真实网络切换 | ⛔ |
| 单实例在线设备 | 10,000（横向扩展后线性增长） | **10,000 连接全部存活**：P50 8 ms / P95 27 ms / P99 52 ms / max 477 ms，RSS 411 MB（≈41 KB/连接） | [loadtest.md](loadtest.md) §3 | ✅ |

**长跑那条为什么还是 🟡 而不是 ✅**：服务端侧 8 小时跑完了（上面那行就是实测数字，RSS 没有单调增长），
但**那是信令层的空跑**——没有真实远控画面、没有丢帧曲线。真要说「8 小时不断流」，得让一对真实客户端连 8 小时。

**10,000 连接那条的边界**：这是**信令层**（WS 建连 + Hello + 心跳）的压测，
不含媒体流；两台副本各 5,000 时 P99 18 ms / RSS 202 MB（≈40 KB/连接），
说明内存随副本数线性分摊。

---

## 二、§10 安全要求

| # | 要求 | 实现位置 | 证据 | 判定 |
|---|---|---|---|---|
| 1 | 账号即网络边界：网名/密钥由服务端保管与轮换，撤销即失去入网资格 | `er-server::network`、`er-server::service` | 网络密钥只以密文入库（AEAD）；轮换版本 +1 并踢在线设备；`network::tests` 6 条 | 🟡 **「撤销即失去入网资格」不成立**：撤销只把设备标记进「待移出虚拟网」队列，vendored EasyTier 没有按 peer 移除的能力（G37）。想真踢只能撤销后轮换密钥，代价是其它设备全部重新入网 |
| 2 | 图形验证码一次性、失败计数双维度 | `er-server::captcha`、`ratelimit` | 8 条用例：一次性、错答案即消费、未知 id 与错码**同码同文案**、A 的码解不开 B、空码拒绝 | ✅ **但没有「绑定」**——`captcha.rs` 里没有任何 IP/UA 逻辑，需求（§第 72 行）也只要求「一次性、120s 过期」。以前这一行写着「绑定」，是文档夸大（2026-11-30 更正） |
| 3 | 9 位设备码跨账号返回同一错误并限流 | `er-server::routes::devices` | `security-acceptance` 第 5 条（1000 次 → 429）；第 1 条（越权与不存在同响应） | ✅ |
| 4 | 连接验证码 Argon2id 存储、每会话 5 次上限 | `er-server::service::session` | `security-acceptance` 第 6 条（断言会话**状态**为 rejected） | ✅ |
| 5 | 配对 PIN 短 TTL、一次性 | `er-server::pairing` | `security-acceptance` 第 7 条；`pairing_attempt_budget_locks_the_code_even_when_correct`（预算用完后**正确码也拒**） | 🟡 **「绑定 session_id」不成立**：表里记了 `session_id`，但 `consume_device_pin` 的 WHERE 只按 `device_id`，从不校验（2026-11-30 核对） |
| 6 | 免密默认关、开启需本地二次确认、服务端可一键全关 | `er-server::state::unattended_allowed`、`routes::devices` | 三态判定 + `state::tests` 断言「默认开 / 开关关掉」 | ✅ **三处默认值要说清**：设备策略默认 `approval`（`migrations/0006` 的 `DEFAULT 'approval'`）——所以「默认关」成立；**但全局开关 `unattended_allowed` 默认是 `true`**（`config.rs:175`），它表示「允许被开启」而不是「已经开启」。想彻底封死要显式设 `false` |
| 7 | 运营后台独立鉴权域、操作全审计 | `er-server::admin`、`routes::admin` | `security-acceptance` 第 2 条（用户令牌调 `/admin/*` → 403 且审计有记录） | ✅ |
| 8 | 日志脱敏：密钥/PIN/验证码/令牌不落明文 | `er-server::util::redact_url_credentials`、`error.rs` | `security-acceptance` 第 9 条（扫响应体）；数据库/Redis 错误文本脱敏 3 条用例 | ✅ |
| 9 | 客户端不可信：授权在服务端；请求签名（HMAC+时间戳+nonce）、令牌绑指纹、证书固定、拒绝低版本 | `signature`、`routes::device_guard`、`auth` | 签名覆盖 method/path/body/nonce 且 **nonce 限字符集**（防拼接歧义）；`alg:none` 攻击 8 种组合全拒 | 🟡 **签名与低版本拒绝都成立**；但「令牌绑指纹」是**条件成立**——`device_guard` 里那段 403 包在 `if config.require_fingerprint` 里，而它**默认 `false`**（G30）。TLS 固定与安装包签名见下 |

**第 9 条里两项单独说明**：

- **TLS 证书固定**：bootstrap 下发 `tls_pins`，客户端侧校验在 `er-control-client`；
  真实握手需要可用的证书链，本机无签名证书 → 只有单元层面的解析与匹配，🟡。
- **安装包签名**：Windows Authenticode / macOS Developer ID + 公证 / Android keystore
  全部需要证书与 Xcode（P10-T7）→ ⛔。

---

## 三、§11 发布验收清单

| # | 条目 | 状态 | 说明 |
|---|---|---|---|
| 1 | 新装客户端 → 注册（图形验证码）→ 登录 → 看到设备列表，全程无配置文件、无命令行 | 🟡 | 服务端侧全通（`control_plane` 端到端用例）；**客户端 UI 未在真机跑过** |
| 2 | 两台设备同账号 → 自动入网 → 三种连接方式各走通一次 → 看到对方屏幕 | ⛔ | 需要第二台设备与真实网络 |
| 3 | 键鼠可用；断网 5 秒后画面自动恢复 | ⛔ | 输入注入在 `er-input` 有 5 条用例（合并/钳制/修饰键/失焦补发），端到端待真机 |
| 4 | 被控端托盘常驻，可切换策略、可一键暂停被控 | 🟡 | 菜单模型与状态映射 7 条用例；**原生渲染待 Xcode** |
| 5 | Android 主控端「登录 → 连接 → 硬解 → 触摸」闭环 | ⛔ | 需要 Android 设备与 MediaCodec 后端（P7-T2/P8-T12） |
| 6 | 服务端审计可查：谁、何时、以何种方式连了哪台设备 | ✅ | `audit` 列表接口 + 每个状态迁移都写审计；文件审计用例断言「每条事件都挂在具体 session 上」 |
| 7 | 关掉服务端 → 客户端明确报「无法连接服务器」，不静默失败 | ✅ | [failure-drill.md](failure-drill.md)：Postgres 不可用 → healthz 503 + 业务 5xx；Redis 不可用 → 启动 10 s 内明确失败 |
| 8 | 产物中不含上游官方二进制（EasyTier / Sunshine / Moonlight） | 🟡 | EasyTier 以**源码 vendored + 静态链接**（`er-mesh`）；Sunshine 由被控端在运行期按需获取。打包产物核对需在打包流水线做（P8-T10） |

---

## 四、这套代码的验证面到底有多大

| 维度 | 数字 | 来源 |
|---|---|---|
| 自动化测试 | **900 条**，74 个测试套，全绿（另有 Web **83 条**、Flutter **80 条**） | `cargo test --workspace` / `npm test` / `flutter test` |
| 静态检查 | `cargo clippy --workspace --all-targets -- -D warnings` 退出 0 | 同上 |
| 安全验收（§14 十条） | **9 项 ✅ / 1 项 🟡 / 0 项 ⛔**（第 8 条 🟡，见该表说明） | [security-acceptance.md](security-acceptance.md) |
| 故障演练 | 4 项全通，发现并修掉「Redis 挂住不报错」 | [failure-drill.md](failure-drill.md) |
| 负载 | 10,000 信令连接 / 双副本各 5,000 / 2,000 连接 390 s 长跑 | [loadtest.md](loadtest.md) |
| 文件传输（**服务端**） | 1 GiB 实测 **26.8 s（38.2 MiB/s）**，512 MiB 处断点续传，SHA-256 一致 | `er-data/tests/p9_acceptance.rs` |
| 文件传输（**客户端**） | ⛔ **未接**：没有任何客户端去取 `dt1` 令牌（`/sessions/:id/data-token` 只有测试在调，见 G32） | 全仓扫端点调用方（2026-11-30） |

---

## 五、明确没做到的事

1. **所有与「画面」相关的数字都没有**：首帧、glass-to-glass、丢帧、硬解——没有渲染就没有这些数。
2. **三种连接方式的端到端都没跑过**：直连/中继/打洞需要两台真机与真实 NAT。
3. **平台原生层没编译过**：纹理插件、托盘渲染、硬解后端都要 Xcode / Android SDK。
4. **打包与签名没做**：没有证书，也没有打包流水线。
5. **长跑只跑过服务端信令层**：8 小时那一轮跑完了（§9 有数字），但那是空跑——没有真实画面、没有丢帧曲线。
6. **网页端看不到画面，也不能转发键鼠**（G40）：服务端那条路（`/sessions/:id/media` + `media_bridge` + `er-ws-media` 帧头）是通的，
   但 `apps/web/src` 里没有任何解码代码。界面上现在直说「网页端只做会话管理」。
7. **撤销设备不会吊销 Sunshine 客户端证书**（G41）：被撤销的主控端仍能直连该主机的 Sunshine 端口，不经过我们的服务端。
8. **撤销设备不会把它单独踢出虚拟网**（G37）：vendored EasyTier 没有按 peer 移除的能力，只能靠轮换网络密钥。

这八项都不是"没时间"：1–4 是**本机环境不具备**，5–8 是**能力缺口**（有的需要给上游打补丁，有的是产品取舍）。
补齐它们的路径写在 [development-master-plan.md](../plan/development-master-plan.md) 的 P7/P8/P10/P11 与
[known-gaps.md](../architecture/known-gaps.md) 的 G37/G40/G41 里。
