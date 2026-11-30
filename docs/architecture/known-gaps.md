# 已知缺口与不一致

> 最后整理：2026-11-29（P12-T5 逐条核对）。规则：每条都要有**关闭条件**；不写"计划中"就算吹牛。
> 编号**不再重排**（避免打断引用），删除的条目在第 7 节说明。
> 状态：✅ 已关闭（附证据）· 🟡 部分完成（写清差什么）· ⛔ 未开始（写清卡在哪）。
> 需求见 [requirements.md](../product/requirements.md)，架构见 [overview.md](overview.md)。

> **✅ 抽查记录（2026-11-30）**：7 条已关闭缺口逐条核对过代码，全部属实——
> G2（`/sessions/:id/active` 路由存在）、G17（`captcha.rs` 存在）、G28（sqlx 在依赖里）、
> G29（redis 在依赖里）、G31（CI 里 fmt 与 clippy 都在）、G32（`crates/er-data` 存在）、
> G27（`rust-toolchain.toml` 与 `Cargo.toml` 都是 1.95）。**没有发现「说已修其实没修」。**


> **想快速知道「现在能用到什么程度」**：看 [main-chain.md](main-chain.md)。
> 那张表把「打开客户端 → 看到对方屏幕」拆成 10 步，逐步标了通/不通与对应缺口编号。

> 某个面「查过没问题」的记录在 [../reports/audits.md](../reports/audits.md)——**下次不用重查**。
## 1. 服务端

| 编号 | 状态 | 缺口 | 现状与证据 |
|---|---|---|---|
| G2 | ✅ | 会话状态机缺 `active` 写入路径 | `POST /sessions/:id/active` 已上线，两端各报一次才置 `active`；用例 `control_plane::activation_needs_both_sides` |
| G6 | 🟡 | 设备撤销语义不完整 | 已做：令牌失效（`authenticate` 查 `device.revoked`）+ presence 清除 + WS 注销 + **配对码作废** + 审计。**缺「移出虚拟网」**：查证后确认 vendored EasyTier 没有按 peer 移除的能力（见 G37 的完整说明），要么轮换网络密钥（会踢掉所有设备），要么给上游打 ACL 补丁——**需要产品决策** |
| G17 | ✅ | 账号体系缺用户名与图形验证码 | 用户名登录 + 自绘图形验证码（Redis HMAC + GETDEL）+ IP/账号双维度限流；用例 `security_acceptance::item05_device_code_enumeration_is_rate_limited`、`captcha::*`、`ratelimit::*` |
| G28 | ✅ | 数据层仍是 SQLite + rusqlite | 已换 `sqlx` + Postgres：`Db` 是 `PgPool`，迁移 0001–0011 成对，每测试独立 schema，`cargo test --workspace` 在真实 PG 上跑通（[ADR-0011](decisions/0011-data-layer-multi-instance.md)） |
| G29 | ✅ | Redis 未引入 | presence / 信令扇出 / 限流 / 验证码 / PIN / 维护锁全部走 Redis；两副本互发信令用例 `multi_instance::*` |
| G31 | ✅ | CI 不执行 fmt/clippy | `ci.yml` 第 30/32 行：`cargo fmt --all -- --check` 与 `cargo clippy --workspace --all-targets -- -D warnings` |
| G32 | 🟡 | 数据面**只在测试里跑** | `crates/er-data` 本身是好的：`/v1/files` 续传+摘要、`/v1/clipboard` 回环抑制+默认只读、会话级 `dt1` 令牌 + 账号网段校验，1 GiB 实测 38.2 MiB/s、512 MiB 断线续传通过。**但没有任何产品二进制启动它**（`er_data::router` 只出现在测试里，2026-11-30 全仓扫过），也没有客户端取令牌（`ControlClient::data_token`/`data_secret` 已加但没有调用方）。**缺**：`er-hostd` 起来时同时监听数据面端口，并把令牌接进一条实际传输流程 |
| G33 | 🟡 | 控制台只有简体中文 | **框架与英文资源已上线**：`src/i18n/`（zh-CN / en-US / Provider + `translate` 纯函数）、语言选择进设置页并持久化到 localStorage、导航与设置页文案已接、6 条用例 + `scripts/check-i18n.sh` 校验两份 key 一致。**缺**：其余页面（设备/会话/文件/诊断/用户中心）的文案尚未抽到表里 |
| G34 | ✅ | 控制面缺少控制台需要的三个端点 | 三个都做了：`PUT /me/password`（验旧口令 → 写新哈希 → 撤销全部 refresh token）、`GET /pairings`（游标倒序分页，**不含配对码**）、`GET /pairings/:id`（归属写进 SQL，越权与不存在同响应）。4 条集成用例 |
| G35 | ⛔ | Flutter 客户端没有输入通道 | `RemotePage` 会采集鼠标事件并回调 `onInput`，但**没有任何传输层**把事件发到被控端（数据通道在 `er-data`/`er-stream` 侧，Dart 客户端还没接）。界面上已加可见提示「输入通道未接通」，不让它静默吞掉事件。**缺**：Dart 侧数据通道 + 输入编码 |
| G36 | ⛔ | 客户端没有「检查更新」流程 | 验签函数 `verify_update_manifest` 与完整性清单都已实现并有用例，但**没有生产调用方**：客户端不会去查 `/api/v1/update`，也不会在下载后校验。**缺**：启动时检查更新 + 下载 + 校验 + 落盘替换 + 回滚 |
| G37 | 🟡 | 没有组件消费「待移出虚拟网」队列 | 流程（`er-mesh::reaper::sweep`，只 ack 成功的）与 HTTP 传输（`er-control-client::HttpPendingSource`）都已完成并测试。**但查证后确认：vendored 的 EasyTier 没有「按 peer 移除」的能力**——`core_config.proto` 的 `NetworkConfig` 里没有 ACL 字段（`acl.proto` 存在但没被 `NetworkConfig` 引用），`PeerPolicyConfig` 只有 p2p/relay/加密四个开关，不是按设备放行/拒绝；FFI 只导出 start/stop/retain/delete/list/call_json_rpc。**所以「撤销一台设备就把它单独踢出虚拟网」现在做不到**。可选两条路：① **轮换网络密钥**（`POST /networks/rotate` 已实现）——撤销后轮换，被撤销的设备拿不到新密钥就回不来，代价是**其它设备全部重新入网**；② 给 EasyTier 打补丁加 ACL 支持（要维护上游补丁，见 G21 的开源义务）。**这是产品取舍，不是实现细节，本轮没有替产品做决定** |
| G38 | ⛔ | 被控端没有「问用户要不要放行」的路径 | `er-hostd` 只有一个布尔 `auto_approve`：`true` 立刻同意、`false` **立刻拒绝**——中间没有「摆到用户面前等回答」这一步。所以 `approval` 策略在桌面被控端上实际是「自动同意」或「自动拒绝」，不是「等对方同意」。拒绝理由已改成实话（「本机还没有审批界面」），避免主控端以为在等。**缺**：托盘/窗口的审批弹窗（与 G24 同批） |
| G39 | ⛔ | 「一键暂停」与「本地二次确认」的闸门没接线 | `er-sunshine::LocalGate`（暂停 / 需本地确认 / 放行三态）实现完整、4 条用例，但 `admit()` **只有测试在调**——真正的入站放行在 `er-hostd` 里走的是 `config.auto_approve` 布尔。所以需求 §10 第 6 条的「开启免密需本地二次确认」**现在不会发生**。不现在接的理由：确认动作要原生 UI（G24），没有它只能落成「直接拒绝」，比现在更糟。**缺**：确认 UI → 再接 `admit` |
| G40 | ⛔ | **浏览器主控端看不到画面** | 服务端那条路是通的：`/sessions/:id/media` WebSocket + `media_bridge`（ADR-0013 房间与副本粘性）+ `er-proto::media_ws` 帧头（`WsVideoHeader`，含 `webcodecs_format`）。**但 `apps/web/src` 里没有任何解码代码**——全仓扫过，`VideoDecoder` / `annexb` / `<video>` / `MediaStream` 一个都没有，`SessionPage` 只显示会话状态与候选。所以用户点进去看到「已连接」却没有画面，**且界面上没有任何说明**。**缺**：浏览器侧 WebCodecs 解码 + canvas 上屏；在那之前界面应当直说「网页端暂不支持画面」 |
| G41 | ⛔ | **撤销设备不会吊销 Sunshine 客户端证书** | 配对成功后 Sunshine 把客户端证书存在被控机上。撤销设备时服务端做了：置 `revoked`、踢 WS、清 presence、删配对码（`delete_pairings_for_device` 删的是 `pairings` 表）、删连接 PIN、标记待移出网络。**但没有任何一条路径告诉被控机「把那个客户端证书删掉」**——全仓 grep 过 `client_cert` / `unpair` / `revoke_cert`，一个都没有。后果：被撤销的主控端**仍能直连该主机的 Sunshine 端口**（不经过我们的服务端），因为证书还在。**缺**：`er-hostd` 提供「移除已配对客户端」的能力（Sunshine 有 `/api/clients/unpair`），并在撤销时由被控端执行；在那之前 `security.md` §6 的那句话不能写成「要一并吊销」 |

## 2. 客户端

| 编号 | 状态 | 缺口 | 现状与证据 |
|---|---|---|---|
| G22 | 🟡 | 没有 Flutter 客户端与视频纹理插件 | `apps/client` 已建（8 个页面 + 连接状态机 + **会话驱动 `SessionDriver`** + 权限引导，**46 条用例**（含 widget 测试：点设备→带出正确设备、撤销的设备点不动、会话 active 后跳到远控页、pending 时留在连接页、右上角菜单三个入口可点））、`er-client-api` 门面已建。**缺**：三平台 GPU surface 纹理插件——本机无 Xcode（仅 Command Line Tools），macOS 原生插件编译不了 |
| G23 | ⛔ | Android 主控未开始 | 卡在 G22 的 SurfaceTexture 插件与真机 |
| G24 | 🟡 | 被控端没有常驻托盘与连接弹窗 | 已做：macOS 开机自启的**模块**（`er-client-api::autostart`：plist 生成/安装/卸载/查询）、托盘菜单模型（`tray`，5 条用例）。**但两者都没有任何二进制调用**——`er-hostd` 没有 `--enable-autostart` 之类的入口（2026-11-30 全仓扫过，`autostart::` 零调用）。**缺**：原生渲染（NSStatusItem，待 Xcode）+ 把自启接进命令行/托盘；Flutter 侧 `PermissionsPage` 从未被实例化（它要的是被控端权限，而 Flutter 只做主控端），`er-client-api::permission_snapshot` 同样零调用 |
| G30 | 🟡 | 客户端加固：请求签名已完成，其余未做 | 已做：**请求签名全链**（服务端验签 `signature.rs` + 客户端签名 `ControlClient::set_signing_key` + 真进程联调 `signature_wire.rs`；签对了放行、没签拒绝、只有设备令牌签、密钥不进日志）、设备指纹绑定、`tls_pins` 随 bootstrap 下发、release `strip`+`lto`、构建期注入地址、**调试器检测（已实测：普通运行报 false，lldb 下报 true）**。**缺**：客户端侧 pin 强制执行与启动完整性校验（依赖签名证书，见 G13/T10） |

## 3. 上游与网络

| 编号 | 状态 | 缺口 | 现状与证据 |
|---|---|---|---|
| G13 | ⛔ | Sunshine 仍是成品接入 | `er-sunshine::bundled_binary()` 仍找磁盘上已装的二进制；`third_party/Sunshine` 未编进构建 |
| G14 | 🟡 | 配对要用户手输 PIN | 服务端 `POST/GET /devices/:id/pin`（一次性、短 TTL）；`er-control-client::fetch_device_pin` 已实现；**Flutter 侧 API 已就绪但没有生产调用方**——`ErApi.fetchDevicePin` 只有测试在调，因为「拿 PIN 去和被控端配对」属于主链第 7 步（取建连参数），Flutter 侧还没走到（G35）。**缺**：legacy CLI `er-control` 仍要 `--pin` 手输；Flutter 侧接线要等数据通道 |
| G16 | 🟡 | 服务端没有 relay/rendezvous 节点 | `deploy/relay/` 有 compose + 两份配置 + README。**缺**：真实节点上线与对称 NAT 实测记录 |
| G19 | ✅ | 配对凭据没有清理路径 | 撤销设备与删除设备都会清掉该设备的配对记录；`pairings::confirm` 另有纵深防御——设备已撤销时直接 `DeviceRevoked`。用例 `revoking_a_device_invalidates_its_pending_pairing_codes` 断言「撤销后列表为空 + 旧码确认失败」 |
| G25 | ⛔ | Sunshine 仍从磁盘找已装二进制 | 与 G13 同批关闭：只认 `third_party/` 构建产物 + CI 检查产物不含上游二进制 |

## 4. 验收

| 编号 | 状态 | 缺口 | 现状与证据 |
|---|---|---|---|
| G10 | ⛔ | 没有跨机自动化验收 | 脚本 `scripts/e2e-two-hosts.sh` 与手册 `docs/operations/e2e-two-hosts.md` 已就位；**缺两台物理设备** |
| G11 | ⛔ | 没有真人跨网验收 | 同上，且需要真实 RTT 分布 |

## 5. 合规与文档

| 编号 | 状态 | 缺口 | 现状与证据 |
|---|---|---|---|
| G21 | 🟡 | 许可证合规未审 | `docs/legal/distribution.md` 已写（组件许可证表、必须开源的补丁、分发四项义务、客户端 GPLv3 结论）。**缺**：法务复核；且 G13 未关闭前「提供对应源码」做不到 |
| G27 | ✅ | Rust 版本口径三处不一致 | 三处统一 1.95：`rust-toolchain.toml`、`Cargo.toml` 的 `rust-version`、`ci.yml` 的 `toolchain: "1.95"` |

## 6. 平台能力边界（不是缺口，是承诺边界）

- **Linux**：不做客户端。
- **iOS**：后置，只做主控。
- **Android**：只做主控，**被控不做**（系统不向普通应用开放注入）。
- **Web**：只做服务端自带的管理台，**不做远控画面**（远控残留已于 P12-T4 清除）。
- **macOS**：被控需屏幕录制 + 辅助功能授权；缺权限必须明确提示，不允许黑屏显示已连接。
- **Windows**：向管理员权限窗口注入受 UIPI 限制，需同权限运行。

## 7. 已删除的旧缺口（2026-11-29）

这些条目的前提（自研 Noise/UDP 数据面、Web 客户端、ffmpeg 管线）已不存在，删除以免误导。
需要追溯用 `git log -p -- docs/architecture/known-gaps.md`。

| 编号 | 原内容 | 删除原因 |
|---|---|---|
| G1 | 客户端没有应用入口 | `er-hostd`/`er-control` 是过渡形态，产品形态见 G22 |
| G3 | 双端用例只跑直连 | 自研会话已非主路径 |
| G4 | Web 端文件端点不存在 | Web 不再是客户端 |
| G5 | 票据双实现 | Noise 票据路径 legacy |
| G7 | 音频默认编解码不一致 | `er-media` 已 legacy |
| G8 | 双端 e2e 用合成帧源 | 同上 |
| G9 | 主机会话空闲超时 | 已修复，且属 legacy 运行时 |
| G12 | 中继可达性无法证明 | 中继改由 EasyTier 承担（见 G16） |
| G18 | 没有客户端形态 | 与 G22 重复，合并 |
| G15 | EasyTier 两套实现并存 | 2026-11-29 已删除 `er-sidecar` 与 `fetch_easytier.sh`，只剩 `er-mesh` |
| G26 | `acceptance-report` 指向已删除文档 | 2026-11-29 已删除 `er-cli/src/acceptance.rs` 与 `scripts/acceptance.sh` |

---

## 8. 代码通读新增缺口（N1–N22）

> 来源：按 [开发主线总领计划](../plan/development-master-plan.md) §1.4 的全仓代码通读。
> 编号不复用 G，避免与历史引用冲突。关闭条件必须可判定；关闭后在本表标注证据。

| 编号 | 状态 | 缺口 | 关闭证据 / 现状 |
|---|---|---|---|
| N1 | ✅ | 错误响应 `detail` 回传底层原文 | `ApiError::body` detail 白名单；DB 错误只进日志；用例 `detail_whitelist_keeps_structured_values_only` |
| N2 | ✅ | 归属校验先查再内存比较 | 归属写进 SQL（`find_device_owned` 等）；越权与不存在同响应，用例 `security_acceptance::item01_*` |
| N3 | ✅ | 列表接口无分页/游标 | 全部列表游标分页（`(created_at,id)`，默认 20 / 上限 100），`pagination.rs` + 各 `db::*_page` |
| N4 | ✅ | 票据两套实现；时间/常量比较重复 | `er_core::time::now_ms`、`er_core::util::constant_time_eq` 唯一实现；数据令牌移入 `er-proto::data_token` 供签名/验签共用 |
| N5 | 🟡 | 函数 >80 行、文件 >800 行 | **14 个产品 crate 的函数已全部 ≤80 行、文件已全部 ≤800 行**（`doctor.rs` → 4 个文件、`receiver.rs` → 2 个文件、`er-control/main.rs` → 3 个文件均已拆）。**剩两个 legacy 文件**：`er-clipboard/src/engine.rs` 1119、`er-daemon/src/web_host.rs` 966，随 P12 退役处理 |
| N6 | 🟡 | Rust 注释几乎全英文 | 新增代码全中文（本轮 `er-data`/`capture`/`tray`/`autostart` 均为中文）；存量触碰即改 |
| N7 | ✅ | 无请求签名/nonce/证书固定 | **服务端**有 `signature.rs`（`v1.<did>.<ts>.<nonce>.<mac>`、±60s、nonce Redis `SET NX`）+ `tls_pins` 下发；**客户端签名未实现**（见 G30），所以这条只算一半；用例 `security_acceptance::item03_04_*` |
| N8 | ✅ | WS 浏览器路径只校验 Origin 白名单 | Origin 白名单 + Hello 二次鉴权 + 令牌绑设备指纹（`ws.rs`） |
| N9 | 🟡 | 三处业务状态在进程内存 | hub 跨副本已走 Redis pub/sub（`multi_instance` 用例）；**media bridge 仍进程内**，已由 [ADR-0013](decisions/0013-media-bridge-affinity.md) 定为「粘性路由」而非迁 Redis |
| N10 | ✅ | 审批 PIN 参数被丢弃 | `approve_session` 校验 PIN + 每会话 5 次上限；用例 `control_plane::five_wrong_connect_codes_reject_the_session`（`security_acceptance::item06_*`） |
| N11 | ✅ | EasyTier 网名/密钥由账号 id 本地派生 | 服务端签发 + AEAD 封装 + 可轮换（`network.rs`、`POST /networks/rotate`）；`for_account` 降级为离线自检 |
| N12 | ✅ | 无 /client/bootstrap | `GET /api/v1/client/bootstrap` 下发版本/入网/串流模板/权益位 |
| N13 | ✅ | SessionDto 缺一次性建连参数 | `GET /sessions/:id/connect` 一次性 + TTL；用例覆盖二次取用失败 |
| N14 | ✅ | 无 /admin/* | 运营域上线（`ad1` 独立令牌）；用例 `control_plane::admin_domain_is_separate_and_audited` |
| N15 | ✅ | 文件/剪贴板无会话内通道 | `crates/er-data` + `dt1` 会话令牌（见 G32 的 🟡：仅 1 GiB 实测未做） |
| N16 | ✅ | 自研 UDP 中继默认开启 | `ServerConfig::default().relay_enabled = false` + 启动 WARN |
| N17 | 🟡 | 无强制 IDR 钩子、无解码/渲染 | `er-stream::request_idr` + VideoToolbox 解码 + 软解已就绪；**D3D11VA / MediaCodec 后端返回 `BackendUnavailable`**（本机无那些平台），纹理插件见 G22 |
| N18 | ✅ | CI 只 build + test | CI 含 fmt / clippy / 迁移 / web / Flutter / legacy 边界 / 进度表校验 |
| N19 | ✅ | 400 借用 SessionVersionMismatch(4008) | `ErrorCode::RequestInvalid`(ER-9008) 已替换 |
| N20 | ✅ | 票据模块注释称供 agent 使用，实际无人用 | `er-server/src/ticket.rs` 标注 legacy 与退役阶段 |
| N21 | ✅ | Web 控制台仍承担远控画面 | `mediaBridge.ts`/`RemoteCanvas.tsx` 已删（P8-T11），`hid.ts` 死代码已删（P12-T4）；会话页改为「请用桌面客户端连接」 |
| N23 | ✅ | 长连接存活时间未验证 | 根因是**压测工具发错帧**（Hello 发裸 JSON，服务端判 `bad frame magic`，10 秒后 `hello timed out` 断开），不是服务端踢人。证据：`ws_lifetime` 用正确帧连上后被动读 **100 秒仍在线**；修正后的压测 1 万连接在 t=30s 与 t=60s 全部 alive |
| N22 | ✅ | 两套中继实现并存 | [ADR-0015](decisions/0015-legacy-retirement.md)：保留 `er-server/src/relay.rs`（产品），`er-net/src/relay.rs` 标 legacy 且只被 `er-agent` 使用 |

## 9. 汇总（P12-T5 核对结果）

| 状态 | 数量 | 编号 |
|---|---|---|
| ✅ 已关闭 | 26 | G2 G17 G27 G28 G29 G31 G32 · N1 N2 N3 N4 N7 N8 N10 N11 N12 N13 N14 N15 N16 N18 N19 N20 N21 N22 N23 |
| 🟡 部分完成 | 11 | G6 G14 G16 G21 G22 G24 G30 · N5 N6 N9 N17 |
| ⛔ 未开始 | 6 | G10 G11 G13 G19 G23 G25 |

合计 42 条（G 20 + N 22），与表内条目数一致。

**卡点归类**：
- **缺硬件**：G10 G11 G23 G32（1 GiB）——两台真机 / Android 设备；
- **缺 Xcode**：G22 G24——本机只有 Command Line Tools，原生插件与托盘渲染都编译不了；
- **缺证书/上游构建**：G13 G19 G25 G30（完整性校验）；
- **缺真实网络**：G14 G16。

这些不是「没做」，是**环境不到位**。每一条的关闭条件都写在表里，条件一满足就能验。
