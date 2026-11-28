# EasyRemote 总体架构（Phase 1）

> 本文是 Phase 1 架构交付物的入口文档。姊妹文档：[客户端架构](client-architecture.md)、[服务端架构](server-architecture.md)、[网络架构](network-architecture.md)、[串流架构](streaming-architecture.md)、[安全模型](security.md)；产品基线见 [需求基线](../product/requirements.md)；部署运维见 [部署手册](../operations/deployment.md)。
>
> **事实核实基准**：2026-11-28 15:4x 的工作树（`git status` 显示 crates/、apps/、docs/ 全部为未跟踪状态，尚无首个提交）。本文所有"已实现/部分实现/未实现"的判断都来自逐文件阅读源码，不来自 README、注释里的计划或 ADR 的愿景描述。代码仍在被并行修改，若与本文件冲突，以 `crates/` 当前内容为准，并请回改本文件。

## 目录

- [0. 文档定位与阅读顺序](#0-文档定位与阅读顺序)
- [1. 系统分层](#1-系统分层)
- [2. 模块职责矩阵](#2-模块职责矩阵)
- [3. 控制面与数据面边界](#3-控制面与数据面边界)
- [4. 一次连接的完整时序](#4-一次连接的完整时序)
- [5. 六平台角色矩阵](#5-六平台角色矩阵)
- [6. 协议与数据模型速览](#6-协议与数据模型速览)
- [7. 当前实现状态表](#7-当前实现状态表)
- [8. 架构不变量](#8-架构不变量)
- [9. 已知缺口与风险](#9-已知缺口与风险)
- [10. 文档地图与维护约定](#10-文档地图与维护约定)

---

## 0. 文档定位与阅读顺序

| 读者 | 建议顺序 | 关注点 |
|---|---|---|
| 新加入的工程师 | 本文 → [client-architecture](client-architecture.md) → [server-architecture](server-architecture.md) | 分层、边界、状态表 |
| 网络/串流方向 | 本文 3/4 节 → [network-architecture](network-architecture.md) → [streaming-architecture](streaming-architecture.md) | UDP 数据面、握手、分片 |
| 安全评审 | 本文 3/5 节 → [security](security.md) | 信任边界、票据、权限位 |
| 运维/SRE | [server-architecture](server-architecture.md) → [deployment](../operations/deployment.md) | 配置、备份、故障码 |
| 产品/测试 | [requirements](../product/requirements.md) → 本文第 7 节 | 承诺边界与验收 |

本文只描述**已经写进 `crates/` 的结构**。任何"应该做但没做"的内容集中在第 7、9 节，用"未实现（计划：…）"标注，不与现状混写。

### 0.1 一个必须先说清楚的结论

仓库当前是**库层（library）完整、应用层（app）未接线**的状态：

- 协议、加密、网络、媒体、文件、剪贴板、输入、控制面服务端都有可编译、可测试的实现；
- `crates/er-agent` 目前只有 `session.rs`（对等会话）与 `selftest.rs`（回环自检），**没有**负责"读配置 → 登录 → 注册设备 → 连 WS → 建会话 → 起采集/编码"的守护进程；
- `crates/er-cli` 的 `main.rs` 只有一行打印版本号；
- 桌面壳、移动壳、托盘、安装包均不存在。

因此第 4 节的时序是"**协议与库层已具备、编排层待接线**"的时序：每个步骤都标了代码落点与状态。

---

## 1. 系统分层

### 1.1 分层图

```
┌──────────────────────────────────────────────────────────────────────────────┐
│ L5 交付形态层                                                                 │
│   Web 控制台 (apps/web, React+TS+Vite)      桌面壳 / 移动壳 / CLI（未实现）      │
└───────────────┬──────────────────────────────────────────────┬───────────────┘
                │ HTTPS REST + WSS（控制面）                      │ 进程内调用 / FFI（计划）
┌───────────────▼──────────────────────────────────────────────▼───────────────┐
│ L4 编排层  crates/er-agent                                                    │
│   session.rs  : Noise 握手 → 可靠控制流 → 媒体通道（SessionRunner）             │
│   selftest.rs : 回环端到端自检（握手/输入/剪贴板/视频/文件）                      │
└───────────────┬──────────────────────────────────────────────────────────────┘
                │ 直接调用（同一进程，无 IPC）
┌───────────────▼──────────────────────────────────────────────────────────────┐
│ L3 核心库层（全部为普通 Rust crate，可单独测试）                                 │
│  er-core     标识 / 错误码 / 配置 / 日志 / 版本                                 │
│  er-proto    线格式：REST DTO、WS 信令、Peer 消息、媒体头、文件块、输入事件        │
│  er-crypto   设备身份、Noise XX、记录层与 AEAD、票据、配对码、本地密钥存储         │
│  er-net      候选收集、STUN、路径健康、中继客户端、可靠字节流、媒体收发             │
│  er-media    采集（ffmpeg 子进程）、H.264 编解码、音频编解码、能力探测             │
│  er-input    HID → 平台键码映射、坐标几何、限速、注入会话                        │
│  er-files    断点续传文件传输（分块 / 日志 / 哈希 / 路径沙箱）                     │
│  er-clipboard 文本剪贴板同步（轮询 / 去重 / 回环抑制 / 权限闸门）                  │
└───────────────┬──────────────────────────────────────────────────────────────┘
                │
┌───────────────▼──────────────────────────────────────────────────────────────┐
│ L2 平台适配层（cfg 条件编译，按平台各一份）                                       │
│  macOS   : avfoundation 采集 · VideoToolbox/libx264 编解码 · CGEventPost 注入    │
│            · pbcopy/pbpaste 剪贴板 · 0600 文件密钥存储                          │
│  Windows : SendInput 注入代码存在（未在本机验证）· gdigrab 仅探测 · 剪贴板未实现    │
│  Linux   : uinput 注入代码存在（未验证）· x11grab 仅探测 · 剪贴板未实现            │
│  Android : 无代码（计划：MediaProjection/MediaCodec + FFI）                     │
│  iOS     : 无代码（计划：VideoToolbox 解码 + FFI，仅主控）                        │
│  Web     : 浏览器沙箱：无注入、无被控、无原生采集                                 │
└───────────────┬──────────────────────────────────────────────────────────────┘
                │ 系统调用 / 设备 / 子进程
┌───────────────▼──────────────────────────────────────────────────────────────┐
│ L1 系统与外部依赖层                                                            │
│  OS 图形与输入 API · TCC/UAC 权限 · ffmpeg 可执行文件（LGPL 构建）               │
│  SQLite（控制面）· UDP 网络 · STUN 服务器 · 中继（自建，同进程）                  │
└──────────────────────────────────────────────────────────────────────────────┘

   ╔══════════════════════════════════════════════════════════════════════════╗
   ║ L0 服务端（独立进程，不参与端到端加密）  crates/er-server                    ║
   ║   config · db(SQLite) · auth · ticket · pairing · service · hub            ║
   ║   routes(REST/WS) · ws(信令) · relay(UDP 转发)                             ║
   ╚══════════════════════════════════════════════════════════════════════════╝
```

### 1.2 每层允许依赖谁

| 层 | 允许依赖 | 禁止依赖 | 代码层面的强制手段 |
|---|---|---|---|
| L5 前端 | L4 的 HTTP/WS 接口（Web）；L4 的 Rust API 或 FFI（桌面/移动，计划） | 直接引 L3 内部类型、直接改数据库 | Web 只 import `apps/web/src/api/*` 的类型；Rust 侧靠 crate 依赖方向 |
| L4 er-agent | er-proto / er-crypto / er-net / er-media / er-files / er-clipboard / er-input | er-server（客户端不编译服务端） | workspace 依赖图，无反向边 |
| L3 核心库 | er-core（所有 crate）；er-crypto ← er-proto（仅类型）；er-net ← er-proto + er-crypto | 任何库 crate 引 er-agent 或 er-server | 见 `crates/*/Cargo.toml` |
| L2 平台适配 | 各平台原生 API、子进程 | 跨平台互相引用 | `#[cfg(target_os = ...)]`；例如 `er-input/src/backend/mod.rs` 有 `compile_error!` 兜底 |
| L1 系统 | — | — | — |
| L0 er-server | er-core / er-proto / er-crypto（仅类型与工具） | er-agent（服务端不建对等会话） | — |

### 1.3 分层带来的三条硬约束

1. **协议类型只有一份**：所有线上结构体都定义在 `crates/er-proto`，服务端、客户端、Web 前端（`apps/web/src/api/types.ts` 手工对齐）都用同一套字段语义。改字段必须同时改 `er-proto` 与 Web 的 TS 类型。
2. **错误码只有一份**：`crates/er-core/src/error.rs` 的 `ErrorCode` 是唯一注册表，含数字编号（`ER-1001`…`ER-9007`）、HTTP 状态映射、i18n slug、可重试性与退避建议。任何模块不得自定义字符串错误码。
3. **加密只发生在 `er-crypto`**：`er-net` 只搬运"已经是密文"的载荷；中继只转发字节。这条约束是"中继零知识"成立的前提（见 [security](security.md)）。

---

## 2. 模块职责矩阵

### 2.1 crate 一览

| crate | 职责 | 关键入口 | 主要外部依赖 | 测试规模（静态计数） |
|---|---|---|---|---|
| `er-core` | 标识符、错误码、配置模型、日志与脱敏、版本常量 | `ClientConfig`、`ErrorCode`、`Id128`、`logging::init/redact` | serde、tracing、rand、thiserror | 19 |
| `er-proto` | 全部线格式与协商模型 | `api`、`control`、`peer`、`media`、`file`、`clipboard`、`input`、`framing`、`capability` | bytes、serde、sha2 | 45 |
| `er-crypto` | 身份、Noise 握手、记录层、票据、配对、密钥存储 | `DeviceIdentity`、`PeerHandshake`、`SessionKeys`、`RecordSender/Receiver`、`ticket_digest` | snow、dalek、chacha20poly1305、hkdf、hmac、subtle | 44 |
| `er-net` | 候选/STUN/路径/中继客户端/可靠流/媒体收发 | `candidate::gather`、`stun::query_any`、`reliable::{ReliableSender,ReliableReceiver}`、`media_transport::{MediaSender,MediaReceiver,BitrateController}`、`path::HealthMonitor`、`relay::RelayClient` | tokio、if-addrs、er-crypto | 41 |
| `er-media` | 采集、H.264 编解码、音频编解码、能力探测（全部经 ffmpeg 子进程） | `capture::FrameSource`、`encode::FfmpegEncoder`、`decode::FfmpegDecoder`、`audio::FfmpegAudioEncoder`、`backends::ProbeReport` | 标准库进程与线程、er-proto（能力模型） | 95 |
| `er-input` | HID 事件 → 平台注入 | `injector::InputSession`、`backend::PlatformPoster`、`mapping`、`geometry::DisplayLayout`、`rate::RateLimiter` | 平台 FFI（CG/sendinput/uinput） | 55 |
| `er-files` | 可续传、可校验的文件传输 | `FileSender`/`FileReceiver`、`run_sender`/`run_receiver`、`path` 沙箱、`journal` | tokio::fs、sha2 | 38 |
| `er-clipboard` | 文本剪贴板同步 | `engine::ClipboardSync`、`permission::ClipboardPermission`、`backend::ClipboardBackend` | tokio（spawn_blocking） | 27 |
| `er-agent` | 对等会话编排 | `session::establish`、`session::SessionRunner`、`selftest::run` | er-net、er-crypto、er-files、er-proto | 1 项集成测试文件（`tests/session_e2e.rs`） |
| `er-server` | 控制面 + UDP 中继 | `routes::app`、`ws::handler`、`service::*`、`relay::RelayService` | axum、rusqlite、argon2、tokio | 65 |
| `er-cli` | 命令行壳（占位） | `main.rs`（打印版本） | er-core | 0 |

> 测试数是 `grep -rE '#\[(tokio::)?test\]'` 的静态计数，不等于 `cargo test` 的实际用例数（含参数化与 `#[ignore]` 差异），也不代表通过。CI 定义见 `.github/workflows/ci.yml`（macos-14 / ubuntu-22.04 / windows-2022 三平台 build+test），本机尚未完整跑过。

### 2.2 依赖方向图

```
                      ┌───────────┐
                      │  er-core  │◄───────────────┬───────────┬───────────┐
                      └─────▲─────┘                │           │           │
                            │                      │           │           │
        ┌───────────┬───────┴────┬───────────┬─────┴────┬──────┴───┬───────┴────┐
        │ er-proto  │  er-crypto │  er-media │ er-files │er-input  │er-clipboard│
        └─────▲─────┘      ▲     └─────▲─────┘    ▲     └────▲─────┴─────▲──────┘
              │            │           │          │          │           │
              │      ┌─────┴───────────┴──────────┴──────────┴───────────┘
              │      │                     │
              │  ┌───┴─────┐          ┌────┴────┐
              └──┤ er-net  │◄─────────┤er-agent │
                 └────▲────┘          └────┬────┘
                      │                   │
                      │                   ▼
                      │            （FFI/进程内，计划）
                 ┌────┴─────┐
                 │er-server │   ← 只依赖 er-core / er-proto / er-crypto 的类型
                 └──────────┘
```

要点：
- `er-net` 依赖 `er-crypto` 只为一件事：拿到 `PacketSender/PacketReceiver` 做"分片后逐包 AEAD"。它不理解密钥协商。
- `er-media` 不依赖 `er-net`：媒体管线只产出 `EncodedFrame`，谁发送由 `er-agent` 决定。这条边界保证"换传输不影响编解码"。
- `er-server` 与 `er-agent` 之间没有任何 crate 依赖；它们共享的只有 `er-proto` 的 DTO 和 `er-crypto` 的票据构造（服务端签发、客户端引用 `ticket_digest` 做 prologue）。

### 2.3 "谁负责什么"的边界划分

| 关注点 | 唯一负责方 | 其他模块的正确做法 | 现有反例（需要修） |
|---|---|---|---|
| 会话状态机 | `er-server::service` | 客户端只读 `SessionState`，不本地推进终态 | 无 |
| 谁是主控/被控 | 控制面创建会话时确定（`controller_device_id` / `host_device_id`） | 对等层用 `Role` 表达同一事实 | 无 |
| 权限裁决 | 控制面（模式裁剪）+ 被控端（运行时二次校验） | 控制器只能"申请"，不能"决定" | 被控端运行时二次校验**未实现**（见第 7 节） |
| 带宽决策 | 接收端反馈 + 发送端 `BitrateController` | 编码参数由控制器/KVM 侧下发 | `BitrateController` 尚未被 `er-agent` 调用（见第 7 节） |
| 路径选择 | 目前无人负责 | 应由会话编排层持有 `HealthMonitor` 并切换 `Dest` | `SessionRunner` 固定 `Dest::Direct`（见第 7 节） |
| 文件路径安全 | `er-files::path`（接收端再校验一次） | 发送端也要自查，但不作为安全边界 | 无 |

---

## 3. 控制面与数据面边界

### 3.1 一张图看清"什么走哪里"

```
        控制器                                            被控端
   ┌──────────────┐                                ┌──────────────┐
   │ er-agent     │                                │ er-agent     │
   │  + 解码/输入  │                                │  + 采集/编码  │
   └───┬──────┬───┘                                └───┬──────┬───┘
       │      │                                        │      │
  (1)  │      │ (2)                               (2)  │      │ (1)
 HTTPS │      │ UDP  ────────── 数据面 ──────────────► │      │ HTTPS
  REST │      │ 直连 或 中继                            │      │ WSS
       │      │                                        │      │
       ▼      ▼                                        ▼      ▼
   ┌────────────────────────────────────────────────────────────┐
   │ er-server（控制面 + 中继）                                   │
   │  REST /api/v1/*  ·  WS /api/v1/ws  ·  UDP relay :3479        │
   │  只看到：账号、设备、会话元数据、候选地址、密文数据报的尺寸/时序   │
   │  看不到：画面、音频、输入、剪贴板、文件内容                      │
   └────────────────────────────────────────────────────────────┘
```

(1) 控制面通道：TLS（生产必须）上的 REST 与 WebSocket，承载身份、存在性、授权与协商。
(2) 数据面通道：一条 UDP 五元组，先跑 Noise XX，之后同一条 socket 上复用四类数据报（握手 / 控制 / 视频 / 音频）。

### 3.2 通道职责表

| 通道 | 传输 | 承载内容 | 谁加密 | 可否被服务端读取 | 代码位置 |
|---|---|---|---|---|---|
| 控制面 REST | HTTPS/JSON | 注册、登录、设备、配对、会话创建/审批/结束、候选提交、中继分配、健康检查 | TLS（部署层） | 能（字段设计上不含内容数据） | `er-server/src/routes/*`、`er-proto/src/api.rs` |
| 控制面 WS | WSS + `FrameKind::Signal` | `Hello/Welcome`、`Presence`、`IncomingSession`、`SessionState`、`Candidates`、`Relay`、`Error`、`Kicked` | TLS | 能 | `er-server/src/ws.rs`、`er-proto/src/control.rs` |
| 对等控制流 | UDP + `MediaKind::Control` 内的可靠字节流 | `PeerMessage`（JSON）：Hello/HelloAck、输入、剪贴板、统计、End；以及 `FrameKind::File` 的文件消息 | ChaCha20-Poly1305（每方向独立密钥） | 不能 | `er-agent/src/session.rs`、`er-net/src/reliable.rs` |
| 对等媒体 | UDP + `MediaKind::Video/Audio` | H.264 Annex-B 分片、AAC/Opus 帧 | ChaCha20-Poly1305（视频/音频不同 nonce 前缀） | 不能 | `er-net/src/media_transport.rs` |
| 对等反馈 | UDP + `MediaKind::Feedback/Probe` | 丢包/抖动/RTT/NACK/请求关键帧 | 同上（反馈复用视频密钥与前缀） | 不能 | `er-proto/src/media.rs` `Feedback` |
| 中继转发 | UDP | 上述所有数据报的密文 | 端到端，中继不参与 | 不能（只见 tag、槽位、长度、时序） | `er-server/src/relay.rs`、`er-net/src/relay.rs` |

### 3.3 四条边界规则

1. **控制面永不转发内容字节**。REST 里没有"上传/下载文件"的路由（`routes/mod.rs` 的路由表可核对），WS 信令里没有媒体帧类型。文件与剪贴板都走对等控制流。
2. **数据面必须能独立于控制面存活一段时间**。会话建立后即使 WS 断开，UDP 上的媒体与控制流仍可继续（代码事实：`SessionRunner` 不引用 hub/WS）。这为"控制面滚动升级"留出窗口；反过来，这也意味着**控制面无法实时掐断一条已建立的数据面**，只能靠对端自觉——这是设计取舍，见第 9 节风险 R3。
3. **中继不改变帧格式**。中继只加 5 字节头（tag + slot），其余字节原样转发，因此"直连/中继"对上层透明（`er-net/src/relay.rs` 与 `er-server/src/relay.rs` 的头部定义一致）。
4. **任何"必须可信"的判断都不放在中继**。中继只做 tag 存在性、槽位绑定与过期检查；身份与权限由 Noise 握手 + 票据 prologue 保证。

### 3.4 反面例子（不要这样做）

- ❌ 为了"简单"把文件分块塞进 REST 上传 → 内容会经过控制面，破坏端到端加密与成本模型。
- ❌ 把输入事件放进 WS 信令 → 增加 RTT（两次公网跳）且服务端可见按键内容。
- ❌ 让中继做"内容清洗/转码" → 中继就必须持有密钥，零知识失效。

---

## 4. 一次连接的完整时序

### 4.1 总览

```
设备A(控制器)        er-server(控制面)                   设备B(被控端)
    │                     │                                  │
 ①  │ POST /auth/register │                                  │
    │────────────────────►│ 建 user + 签发 access/refresh      │
 ①  │ POST /devices       │                                  │
    │────────────────────►│ 存公钥/指纹/能力，返回 device_token │
 ②  │ WSS /api/v1/ws      │◄──────────── 同样握手 ─────────────│
    │ Hello(device_token) │  Welcome + Presence 快照           │
    │◄────────────────────┤  Presence 广播                     │
 ③  │ POST /sessions      │                                  │
    │────────────────────►│ state=pending                     │
    │◄────────────────────┤ 201 SessionDto                    │
    │                     │──── IncomingSession（WS 推送）────►│ 弹审批框
 ④  │                     │◄──── approve（REST 或 WS）────────│ 用户同意
    │                     │  state=approved + 签发 ticket      │
    │◄── SessionState ────┤──── SessionState ────────────────►│
 ⑤  │ POST /sessions/:id/candidates（或 WS candidates）        │
    │────────────────────►│ 存 generation，转发给对方          │
    │◄── Candidates ──────┤──── Candidates ──────────────────►│
    │                     │                                  │
 ⑥  │════════ UDP：Noise XX，prologue=SHA-256("…ticket-prologue"‖ticket) ═══════►│
    │◄═══════════════ 握手完成，两侧各自派生 6 把密钥 ═══════════════════════════│
 ⑦  │◄════════ 视频分片（AEAD，不重传）+ Feedback/NACK ═══════════════════════│
 ⑧  │════════ 输入事件 / 剪贴板（可靠流内 PeerMessage）═══════════════════════►│
 ⑨  │════════ 文件（FrameKind::File + 29 字节块头，可续传）══════════════════►│
 ⑩  │ POST /sessions/:id/end（或 PeerMessage::End / WS End）                  │
    │────────────────────►│ state=ended，释放中继 tag           │
    │◄── SessionState ────┤──── SessionState ────────────────►│
```

### 4.2 逐段说明与代码落点

下表每一行都对应真实代码。**"状态"列区分：库层可用 / 已接线 / 未接线 / 未实现。**

#### ① 注册（账号 + 设备）

| 项 | 内容 |
|---|---|
| 调用 | `POST /api/v1/auth/register` → `POST /api/v1/devices` |
| 请求体 | `RegisterRequest{email,password,display_name}`；`DeviceRegisterRequest{name,capabilities,public_key(base64 Ed25519),os_version}` |
| 服务端行为 | 密码走 Argon2id（`auth::hash_password`）；设备只存 `token_hash = SHA-256(device_token)`；指纹 = `SHA-256(公钥)` 前 16 hex（`routes/devices.rs`） |
| 返回 | `TokenPair`（access/refresh + 过期秒数）；`DeviceRegisterResponse{device, device_token}`（token 只此一次返回） |
| 客户端存储 | `er-crypto::secrets::SecretStore`，0600 JSON，写入走"临时文件 + rename" |
| 状态 | 服务端：已实现（含审计 `auth.register`/`device.register`）。客户端调用代码：未接线（`er-cli` 仍是占位） |
| 失败码 | `ER-1007` 邮箱已存在、`ER-1006` 密码策略、`ER-4008` 请求体不合法（`BAD_REQUEST` 复用该码） |

#### ② 上线（WS 信令 + 存在性）

| 项 | 内容 |
|---|---|
| 调用 | `GET /api/v1/ws`（带 `Authorization: Bearer <access_token>`）→ 首帧 `Hello{device_id, device_token, protocol_version}` |
| 服务端行为 | 升级期先 `auth::authenticate`（必须带设备身份，纯用户 token 会被拒为 `ER-1008`）；`Hello` 10 秒超时（`HELLO_TIMEOUT`）；校验 `device_id` 与 token 一致、协议版本 `is_compatible(1)`；注册 hub，踢掉同设备旧连接（`Kicked`） |
| 返回 | `Welcome{server_time_ms, heartbeat_ms=15000, protocol_version=1}` → 逐台 `Presence` 快照 → 向同账号其他在线设备广播自己上线 |
| 心跳 | 应用层 `Ping/Pong`（`nonce`+`sent_at_ms`），服务端回 `server_time_ms`；RTT 由客户端据此测量 |
| 状态 | 服务端：已实现（`ws.rs` + `hub.rs` + `tests/ws_signal.rs`）；Web 控制台已实现客户端（`apps/web/src/api/ws.ts` 含 `Frame` 编解码）；原生客户端：未接线 |

#### ③ 请求（创建会话）

| 项 | 内容 |
|---|---|
| 调用 | `POST /api/v1/sessions`，body `SessionCreateRequest{target_device_id, permissions?, mode, reason?}` |
| 校验顺序 | 不能控自己 → 目标存在 → 未被撤销 → 同账号 → `capabilities.can_host` → （`require_approval=false` 时目标必须在线） |
| 权限裁剪 | `service::permissions_for_mode`：`view` 强制 `input/clipboard/files=false`；`files` 强制 `video/audio/input/clipboard=false`；`control` 用请求值或默认 `SessionPermissions::control()` |
| 落库 | `sessions` 表，`state=pending`（或自动批准时 `approved` + ticket） |
| 推送 | `IncomingSession{session}` 给被控端 WS；自动批准时改为广播 `SessionState{approved}` |
| 状态 | 已实现（`service::create_session` + `tests/control_plane.rs`） |

#### ④ 审批

| 项 | 内容 |
|---|---|
| 两条等价路径 | `POST /api/v1/sessions/:id/approve` 或 WS `Approve{session_id,pin?}`——都进 `service::approve_session` |
| 关键事实 | 只有 `host_device_id` 本人能批（否则 `ER-4006`）；只允许从 `pending` 迁移（否则 `ER-4003`）；签发票据 `st1.<b64url(payload)>.<b64url(HMAC)>` |
| PIN | `SessionApproveRequest.pin` 与 `PeerMessage::PinRequired/PinSubmit` 类型已定义，但**服务端不校验 PIN**（`approve_session` 的形参名为 `_pin`）。PIN 属"未实现（计划：被控端本地校验 + 限次）" |
| 推送 | 双方各收一条 `SessionState{state, permissions}` |
| 状态 | 已实现（不含 PIN 校验） |

#### ⑤ 候选交换

| 项 | 内容 |
|---|---|
| 两条路径 | `POST /api/v1/sessions/:id/candidates`（返回合并列表，202）或 WS `Candidates{session_id,generation,candidates}` |
| 候选类型 | `kind` 取 `host` / `srflx` / `relay`，优先级 100/80/10（`CandidateDto::priority_for`），`protocol` 恒为 `udp`，`related` 指向 srflx 的本地基地址 |
| 限制 | 单次最多 32 条（`MAX_CANDIDATES`）、地址串 ≤128 字节；generation 单调（`MAX(hint, next)`），`UNIQUE(session_id, device_id, generation)` |
| 服务端行为 | 存 `candidates` 表 → 转发原始列表给对端 → 返回去重并按 priority 降序的合并列表 |
| 状态 | 已实现（库层已有 `candidate::gather` / `stun::query_any`；采集-提交-接收的编排：未接线） |

#### ⑥ 握手（Noise XX + 票据 prologue）

| 项 | 内容 |
|---|---|
| 传输 | UDP，`MediaKind::Handshake`（值 5），`session_tag=0`，`seq=0`，明文 Noise 消息 |
| 参数 | `Noise_XX_25519_ChaChaPoly_BLAKE2s`；消息上限 4096 字节（`MAX_HANDSHAKE_MESSAGE`） |
| prologue | `SHA-256("EasyRemote/v1/ticket-prologue" ‖ ticket_token)`（`er_crypto::ticket::ticket_digest`） |
| 身份绑定 | `expected_remote` 传对端 X25519 静态公钥（来自设备注册），不一致直接 `PeerKeyMismatch` |
| 重试 | 双方各最多 12 次尝试，总预算 `SessionConfig::handshake_timeout = 5s`；发起方把 msg3 连发 3 次（容忍丢包） |
| 完成后 | 两侧持有相同 `handshake_hash` → `SessionKeys::derive(hash, ticket)` 派生 6 把密钥 + 2 个媒体前缀 |
| 状态 | 已实现（`er-agent/src/session.rs`，回环用例在 `er-agent/tests/session_e2e.rs` 与 `selftest`） |

> 注意：握手包本身**没有 AEAD**，安全性来自 Noise 自身的加密与票据 prologue。这也是"票据泄露 = 可被中间人尝试接入"的原因，因此 TTL 默认只有 120s（`ticket_ttl`）。

#### ⑦ 媒体（视频/音频）

| 项 | 内容 |
|---|---|
| 发送 | `MediaSender::send_frame(kind, data, keyframe)` → 按 `MAX_DATAGRAM(1200) - 20 - 16 = 1164` 字节分片 → 每片 AEAD → `Dest::Direct`/`Dest::Relay` |
| 头 | 20 字节：magic `0x45 0x52`、version、kind、session_tag(会话 ID 前 4 字节)、seq（按 kind 独立）、frame_id、fragment_index、fragment_count |
| 接收 | `MediaReceiver::push` 校验 session_tag → 解密（重放则计数丢弃）→ `FrameAssembler` 按 frame_id 重组（超时 250ms 丢弃） |
| 关键帧识别 | `contains_keyframe` 扫描 Annex-B，NAL type 5(IDR) 或 7(SPS) |
| 反馈 | 收端算 `highest_seq/bitmap/loss_permille/jitter_us/rtt_us/queue_delay_ms/target_bitrate_kbps/nack/request_keyframe`，由会话层回发 |
| 状态 | 库层已实现且回环可跑（`selftest` 会传若干视频帧）；采集→编码→发送的生产编排未接线 |

#### ⑧ 输入与剪贴板（可靠流上的 PeerMessage）

| 项 | 内容 |
|---|---|
| 传输 | `MediaKind::Control` 数据报内嵌 `ReliableSender` 分段；收到后先 `Ack::decode` 判断是否为 ACK，否则 `ReliableReceiver::on_data` 重组，再由 `FrameReader` 切出 `Frame` |
| 帧类型 | `FrameKind::Control`(1) 承载 `PeerMessage` JSON；`FrameKind::File`(2) 承载文件消息；`Cursor`(3)、`Video`(4)/`Audio`(5) 为浏览器兜底预留 |
| 输入 | `PeerMessage::Input{event}` → `er-input::InputSession::apply`（限速 1000 eps / burst 250；按键按下表保证 `release_all`） |
| 剪贴板 | `PeerMessage::Clipboard{update}` → `ClipboardSync::apply_remote`（摘要去重 + origin 抑制 + 权限闸门） |
| 敏感标记 | `PeerMessage::is_sensitive()` 对 `Clipboard/Input/PinSubmit` 返回 true，日志层必须脱敏 |
| 状态 | 库层已实现；`PeerMessage` 的编解码与可靠流在 `session_e2e` 中被真实使用；输入注入到本机、剪贴板写入本机的产品编排未接线 |

#### ⑨ 文件

| 项 | 内容 |
|---|---|
| 消息 | `FileMessage::{Offer,Accept,Reject,Progress,Complete,Verified,Cancel,Retransmit,Error}`（JSON，走 `FrameKind::File`） |
| 块 | 29 字节块头：16B transfer_id + 8B offset + 4B len + 1B flags(bit0=last)；块上限 1 MiB（`MAX_CHUNK_LEN`），默认协商 256 KiB |
| 续传 | 接收端写 `.er-files/` 下临时文件 + 日志（每 1 MiB 落盘），`Accept.start_offset` 告知续传点 |
| 校验 | 发送端流式 SHA-256 放入 `FileOffer.sha256`；接收端 `Verified` 前校验，失败 `ER-6007` |
| 状态 | 库层已实现（`er-files/tests/transfer.rs`、`security.rs`；`selftest` 会真实传一个文件并校验） |

#### ⑩ 断开

| 路径 | 行为 |
|---|---|
| 显式结束（推荐） | `POST /api/v1/sessions/:id/end`（body 可选 `reason`）或 WS `End{session_id,reason}` → `state=ended`、`ticket=NULL`、`ended_at` 落库、释放中继 tag、广播 `SessionState{ended}`。对已终态会话幂等（直接返回 DTO） |
| 对等层结束 | `PeerMessage::End{reason}` 由会话层发送，`SessionRunner` 收到 channel 关闭后退出任务；媒体接收器丢弃未完成帧 |
| 连接断开 | WS 断开 → hub 反注册 → 写 `last_seen` → 广播 `Presence{online:false}`；UDP 侧无"心跳超时"自动结束逻辑（未实现） |
| 服务端兜底 | 维护任务每 30s 扫一次：过期会话置 `expired`、清理过期 refresh token 与 pairing、清理过期中继分配 |
| 状态 | 已实现（除"UDP 空闲超时结束会话"） |

### 4.3 各步骤的"库层/接线"矩阵

| 步骤 | 协议与库 | 生产编排（应用入口） | 端到端可运行性 |
|---|---|---|---|
| ① 注册 | 已实现 | 未接线 | 只能通过 curl/Web 控制台 |
| ② 上线 | 已实现 | 未接线（Web 控制台可用） | Web 可用；原生客户端不可 |
| ③ 请求 | 已实现 | 未接线（Web 控制台可用） | 同上 |
| ④ 审批 | 已实现（无 PIN 校验） | 未接线（Web 控制台可用） | 同上 |
| ⑤ 候选 | 已实现 | 未接线 | 只有 `gather` 单测与集成测试 |
| ⑥ 握手 | 已实现 | 半接线（`selftest`/e2e 直调） | 回环可跑，跨机需手工传票据 |
| ⑦ 媒体 | 已实现 | 未接线（缺采集→编码→send_frame 的循环） | 回环可跑假帧 |
| ⑧ 输入/剪贴板 | 已实现 | 未接线 | 回环可跑消息，不落到本机 |
| ⑨ 文件 | 已实现 | 未接线（缺 FileMessage ↔ Frame 的桥） | 回环可跑真实文件 |
| ⑩ 断开 | 已实现 | 部分（REST 可调） | 控制面可跑 |

---

## 5. 六平台角色矩阵

### 5.1 角色定义

- **被控端（Host）**：采集自己屏幕/音频、编码、接收输入并注入、提供文件与剪贴板。
- **主控端（Controller）**：解码渲染、发送输入、发起会话、文件与剪贴板对端。
- **管理端（Console-only）**：只能登录、看设备、发起/审批会话、看诊断，不承载媒体与注入。

### 5.2 矩阵（与 [platform-capability.md](../research/platform-capability.md) 第 10 节一致）

| 平台 | 被控端 | 主控端 | 采集 | 编码 | 解码 | 输入注入 | 剪贴板 | 文件 | 代码现状 |
|---|---|---|---|---|---|---|---|---|---|
| Windows | ✅ 承诺 | ✅ 承诺 | DXGI/WinRT（未实现） | NVENC/AMF/MF（经 ffmpeg，未接） | ✅ 计划 | SendInput（代码存在，未验证） | 承诺（未实现） | ✅ 库层 | 只有 `er-input` Windows 后端与 ffmpeg 探测分支 |
| macOS | ✅ 承诺 | ✅ 承诺 | ffmpeg avfoundation（**已实现**） | h264_videotoolbox/libx264（**已实现**） | ✅ 已实现 | CGEventPost（**已实现**） | pbcopy/pbpaste（**已实现**） | ✅ 库层 | 唯一"采集→编码→注入→剪贴板"都有真实实现的平台 |
| Linux | ✅ 承诺（X11） | ✅ 承诺 | x11grab（未实现，仅探测） | VAAPI/NVENC（未接） | ✅ 计划 | uinput（代码存在，未验证） | 未实现 | ✅ 库层 | `er-input` Linux 后端 + ffmpeg 探测 |
| Android | ⚠️ 仅观看（有条件） | ✅ 承诺 | MediaProjection（未实现） | MediaCodec（未实现） | MediaCodec（未实现） | ❌ 系统不允许 | 有条件 | ✅ 计划 | **无任何代码** |
| iOS | ❌ 不做被控 | ✅ 承诺 | ❌ | ❌ | VideoToolbox（未实现） | ❌ | 有条件 | ✅ 计划 | **无任何代码** |
| Web | ❌ 不做被控 | ⚠️ 仅管理 +（计划）观看 | ❌ 不能采别的设备 | ❌ | WebCodecs（未实现） | ❌ 浏览器不允许 | 有条件 | ⚠️ 仅 HTTP（接口不存在） | 只有控制台（`apps/web`） |

### 5.3 代码里的同一事实

`Platform::can_host()`：Windows/macOS/Linux/Android 返回 true，iOS/Web 返回 false（`er-proto/src/capability.rs`）。服务端 `create_session` 用它拒绝"不能当被控端"的目标（`ER-4006`）。

> 注意：Android 的 `can_host()==true` 表示"技术上可被共享"，**不表示可被控制**。产品承诺是"Android 被控仅观看"，这个限制不写在协议位里（没有 `can_control_by_remote` 字段），目前靠文档约束。→ 建议后续在 `Capabilities` 增加 `input_injection` 能力位，见第 9 节 R5。

---

## 6. 协议与数据模型速览

### 6.1 四类容器

| 容器 | 头部 | 上限 | 用途 |
|---|---|---|---|
| HTTP JSON | — | 由 axum 默认 body 限制 | 控制面 REST |
| `Frame`（framing） | 8B：magic `ER`、ver=1、kind、len(u32 BE) | payload 8 MiB（`MAX_FRAME_LEN`） | WS 信令、对等控制流、文件消息 |
| `MediaHeader`（数据报） | 20B：magic、ver、kind、session_tag、seq、frame_id、frag_idx、frag_cnt | 整包 1200B（`MAX_DATAGRAM`） | UDP 上的一切 |
| `ChunkHeader`（文件块） | 29B：transfer_id(16)、offset(u64)、len(u32)、flags | payload 1 MiB | 文件字节流 |

### 6.2 关键标识

| 类型 | 形态 | 用途 |
|---|---|---|
| `UserId` | `usr_<26 位 Crockford Base32>` | 账号 |
| `DeviceId` | `dev_…` | 设备 |
| `SessionId` | `ses_…` | 会话；其**前 4 字节**同时是 `session_tag` |
| `PairingId` | `pair_…` | 配对 |
| `TransferId` | `tx_…` | 文件传输 |
| 设备指纹 | `SHA-256(Ed25519 公钥)` 前 16 hex | 供用户口头核对 |
| device_token | `erd` 前缀随机串，服务端只存 SHA-256 | WS 二次认证 |

### 6.3 会话状态机（现状）

```
               create(require_approval=true)
                         │
                         ▼
                    ┌─────────┐  approve   ┌──────────┐  end   ┌───────┐
                    │ pending │───────────►│ approved │───────►│ ended │
                    └────┬────┘            └────┬─────┘        └───────┘
                         │ deny                 │ (active 已定义，
                         ▼                      │  但无任何代码写入)
                    ┌──────────┐                │ 过期
                    │ rejected │                ▼
                    └──────────┘           ┌─────────┐
                                           │ expired │
                                           └─────────┘
```

- `SessionState::Active` 在 `er-proto` 与数据库里都存在，但**没有任何代码把它写进库**（`service.rs` 只在 `allocate_relay` 的匹配分支里读它）。也就是说：控制面从不知道"握手已完成"。→ 未实现（计划：对等层握手成功后回调 `POST /sessions/:id/active` 或通过 WS 上报）。
- 终态：`ended / rejected / expired`（`is_terminal()`）。终态下提交候选会得到 `ER-4002`。

---

## 7. 当前实现状态表

> 判定口径：**已实现**=有真实代码+测试且被至少一条路径使用；**部分**=核心逻辑在，但缺关键环节或未接线；**未实现**=无代码，或只有类型/常量占位。

### 7.1 控制面（er-server）

| 能力 | 状态 | 证据 | 缺口 |
|---|---|---|---|
| 账号注册/登录/刷新/登出 | 已实现 | `routes/auth.rs`、`auth.rs`（Argon2id、HS256 JWT、refresh 轮换+家族撤销） | 无邮箱验证、无 2FA |
| 设备注册/列表/改名/信任/删除 | 已实现 | `routes/devices.rs` | 删除是**硬删除**（`DELETE FROM devices`）+ 踢掉 WS 连接；`revoked` 字段没有任何 API 会置 1，因此 `ER-2003` 目前不可达（撤销能力缺失，见第 9 节 R9） |
| 配对码（6 位） | 已实现 | `routes/pairings.rs`、`pairing.rs`（HMAC(salt,code)、5 次上限、TTL 300s） | 码在 `PairingDto` 里明文返回给发起方，需确认前端展示策略 |
| 会话创建/审批/拒绝/结束/查询 | 已实现 | `service.rs` + `routes/sessions.rs` | 无 PIN 校验；无 `active` 迁移 |
| 候选交换 | 已实现 | `service::submit_candidates`、`merge_candidates` | 无 TTL 清理（candidates 只随会话存在） |
| 中继分配 | 已实现 | `service::allocate_relay`、`relay::RelayService::allocate` | 分配后不校验 token；不执行 `max_kbps` |
| WS 信令 | 已实现 | `ws.rs`、`hub.rs` | 无背压（unbounded channel）；单机内存态 |
| 审计日志 | 已实现 | `audit_log` 表 + `record_audit` | 无查询接口（只能进库看） |
| 健康/版本/运行时配置 | 已实现 | `routes/meta.rs` | `release_notes_url` 是 `example.invalid` |
| 多实例 / 水平扩展 | 未实现（计划：presence 外置 Redis + 中继独立 + 会话表仍落库） | — | 当前 hub 是进程内 HashMap |
| 管理后台 | 未实现 | — | 无任何管理接口 |
| 指标导出（Prometheus） | 未实现 | 仅有 `/healthz` 与 tracing 日志 | 见 [deployment](../operations/deployment.md) 监控章节 |

### 7.2 数据面（er-net / er-agent）

| 能力 | 状态 | 证据 | 缺口 |
|---|---|---|---|
| 候选收集（host/srflx） | 已实现 | `candidate::gather`、`local_addresses`（排除 loopback）、`primary_address` | 无 IPv6 双栈优先级策略（只有 v4 优先） |
| STUN（RFC 5389 子集） | 已实现 | `stun.rs`：Binding Request/Response、XOR-MAPPED-ADDRESS、MAPPED-ADDRESS 回退、事务 ID 校验、2 次重试 | 无 TURN 分配、无 ICE 完整状态机、无候选对连通性检查 |
| 打洞 | 部分 | 只有"向候选地址发包 + 握手重试"的隐式行为（`drive_handshake` 最多 12 次） | 无 `Probe`/连通性检查驱动的显式打洞，无 `NetHolePunchFailed` 的判定逻辑 |
| 路径选择 | 未实现（计划：会话层持有 `HealthMonitor`，按 priority 逐对尝试） | `path::order_candidates`、`quality_score` 已实现但无调用方 | `SessionRunner` 固定 `Dest::Direct(remote)` |
| 中继降级 | 未实现（计划：`Dest::Relay` 已就绪，需在直连判定失败后切换） | `media_transport::Dest::Relay`、`relay::RelayClient` 均已实现并通过回环测试 | 无自动切换，无"先直连后中继"的策略代码 |
| 可靠字节流 | 已实现 | `reliable.rs`：窗口 64、RTO 180ms、指数退避、ACK 位图、重传上限 12 | 无拥塞控制（固定窗口）、无 SACK 时间戳 |
| 媒体分片/重组 | 已实现 | `er-proto::media::fragment_frame/FrameAssembler` | 无 FEC |
| NACK / 关键帧请求 | 部分 | `MediaReceiver::on_frame_complete` 生成 NACK 列表、`need_keyframe` | 发送端**没有**处理 `Feedback.nack` 做重传（媒体不重传是设计，但 `request_keyframe` 也无人消费） |
| 带宽自适应 | 部分 | `BitrateController`（AIMD：丢包≥30‰ ×0.8，≤5‰ 且 ≥500ms 时 +5%） | 未被任何上层调用；改码率会重启编码子进程（见 [streaming](streaming-architecture.md)） |
| 中继带宽限速 | 未实现（计划：令牌桶 + 每 tag 计数） | `relay_max_kbps` 只写进 `RelayAllocation.max_kbps` | 服务端不执行 |
| 网络切换恢复 | 未实现（计划：`HealthMonitor` 判死 → 重新收集候选 → 重握手 `rekey`） | — | 无 |

### 7.3 媒体（er-media）

| 能力 | 状态 | 证据 | 缺口 |
|---|---|---|---|
| macOS 屏幕采集 | 已实现 | `capture/macos_ffmpeg.rs`（avfoundation，读取设备列表，按显示序号映射） | 依赖 ffmpeg；未用 ScreenCaptureKit（ADR-0005 计划的替换项） |
| Windows/Linux 采集 | 未实现（计划：gdigrab/x11grab 或原生 DXGI/XShm） | `backends.rs` 有平台分支与设备探测 | 无采集实现 |
| 合成源（测试） | 已实现 | `capture/synthetic.rs`，`FrameSourceInfo.synthetic=true` | 仅测试 |
| H.264 编码 | 已实现 | `encode.rs`（videotoolbox / libx264 / 任意 ffmpeg 编码器名），`MAX_PENDING_FRAMES=90` 背压 | 改码率重启进程；无 HEVC/AV1 生产路径 |
| 解码 | 已实现 | `decode.rs`（SPS 驱动尺寸、showinfo 取 PTS、分辨率变更重启） | 只支持 H.264；必须从 SPS/PPS 开始 |
| 音频编解码 | 已实现（库） | `audio.rs`：AAC/ADTS 默认、Opus/Ogg，48kHz 立体声 s16le | 采集端未接系统音频（macOS 需 ScreenCaptureKit 音轨或虚拟设备） |
| 能力探测 | 已实现 | `backends::ProbeReport`（ffmpeg 路径/版本/编码器/解码器/设备），`capability::apply_to_capabilities` | 只上报 h264 |
| 渲染 | 未实现 | — | 无任何窗口/纹理输出代码 |

### 7.4 输入（er-input）

| 能力 | 状态 | 证据 | 缺口 |
|---|---|---|---|
| HID → 平台键码 | 已实现 | `mapping.rs`（macOS VK / Windows VK / Linux evdev） | 键盘布局非 US 的字符输入走 `Text` 事件，Linux 未实现 Unicode |
| 坐标几何 | 已实现 | `geometry.rs`（多屏布局、Retina 缩放） | Wayland 需 portal 提供的流坐标 |
| 限速 | 已实现 | `rate.rs`（1000 eps / burst 250） | 无按会话的动态调整 |
| 注入会话（防卡键） | 已实现 | `injector.rs` `InputSession`/`release_all` | 未与会话生命周期绑定（无"断开时自动 release_all"） |
| macOS 注入 | 已实现 | `backend/macos.rs`（CGEventPost） | 需辅助功能授权，未授权报 `ER-8001` |
| Windows/Linux 注入 | 部分（代码在，未在本机验证） | `backend/windows.rs`、`backend/linux.rs` | 未跑过真机；Windows 每显示器 DPI、Linux 文本输入有已知缺口 |
| 触摸/手柄 | 类型已定义 | `er-proto::input`（`TouchPhase`、`GamepadState`、按钮位） | 无平台实现（计划：macOS IOHID / Windows XInput / Linux evdev） |

### 7.5 文件与剪贴板

| 能力 | 状态 | 证据 | 缺口 |
|---|---|---|---|
| 文件发送/接收 | 已实现（库） | `er-files`：分块、限速、取消、续传日志、SHA-256 校验、冲突策略 | 未接对等控制流（缺 `FileMessage` ↔ `Frame` 的桥） |
| 路径沙箱 | 已实现 | `path.rs`：单段文件名、无 `..`、拒绝对路径/Windows 设备名/NUL、逐级建目录并拒绝符号链接、目标为符号链接时拒绝覆盖 | — |
| 剪贴板同步 | 已实现（库） | `er-clipboard`：轮询 500ms、摘要去重、origin 抑制、seq 单调、失败退避至 30s | 仅文本；未接会话；图片/富文本无后端 |
| 剪贴板权限 | 已实现 | `ClipboardPermission` 默认拒绝，`require()` 闸门 | 未与 UI/审批流程绑定 |
| macOS 剪贴板后端 | 已实现 | `backend.rs` 走 `pbcopy/pbpaste` | 计划换 NSPasteboard |
| Windows/Linux 剪贴板 | 未实现 | 返回 `ER-9006`（`UnsupportedBackend`） | 需 Win32 Clipboard / X11 selection |

### 7.6 客户端形态

| 形态 | 状态 | 证据 |
|---|---|---|
| Web 控制台 | 已实现（管理/诊断/会话控制） | `apps/web`：登录、设备、设备详情、会话页、文件页、剪贴板页、诊断页、历史、设置、账户；`vitest` + `playwright` 配置齐全 |
| Web 观看远端画面 | 未实现（计划：WebCodecs + WebTransport/WS 兜底） | 无 `RTCPeerConnection`/`VideoDecoder` 代码；`SessionPage` 只有状态与事件日志 |
| Web 传输文件 | 未实现（接口不存在） | `apps/web/src/api/transfer.ts` 明确注释"er-proto 没有文件端点"，请求会 404/`ER-9006` |
| 桌面壳（托盘/窗口/多屏） | 未实现 | 无 `apps/desktop` |
| 移动端 | 未实现 | 无 Flutter/iOS/Android 工程 |
| CLI | 占位 | `er-cli/src/main.rs` 只有 `println!("easyremote {}", APP_VERSION)` |

### 7.7 汇总

| 状态 | 数量（按上表条目） | 典型代表 |
|---|---|---|
| 已实现 | 约 30 项 | 账号、设备、会话状态机、WS、可靠流、分片、macOS 采集/编码/注入/剪贴板、文件库、剪贴板库 |
| 部分 | 约 10 项 | 打洞、NACK、带宽自适应、Windows/Linux 注入、Web 文件 |
| 未实现 | 约 20 项 | 路径选择、中继降级、多实例、Active 状态、PIN、渲染、移动端、桌面壳、Web 观看、监控指标 |

---

## 8. 架构不变量

改代码时若违反以下任一条，应视为架构缺陷而不是"实现细节"：

1. **单一协议定义源**：线上字段只在 `er-proto` 定义；Web 的 TS 类型必须能与之对齐。
2. **单一错误码注册表**：新增失败模式必须加到 `ErrorCode` 并给出数字、HTTP 状态、slug、retry 语义。
3. **加密不越界**：只有 `er-crypto` 产出/消费密钥；`er-net` 只做"逐包 AEAD"的调用方。
4. **控制面不碰内容**：任何"把用户文件/画面/输入经过 REST/WS"的实现都属于违规。
5. **中继零知识**：中继不得解析密文、不得持有会话密钥、不得改写载荷。
6. **媒体不重传**：视频/音频数据报永不重传；丢包靠 NACK + 关键帧恢复（`needs_keyframe_on_path_change` 已表达这一策略）。
7. **可靠流不承载媒体**：控制流有窗口与 RTO，塞入视频会造成队头阻塞。
8. **帧长度先校验后分配**：`Frame::decode` 在分配前检查 `MAX_FRAME_LEN`；媒体头在分配前检查 `fragment_count`。
9. **终态不可逆**：`ended/rejected/expired` 之后不得再迁移（`is_terminal()` 是唯一判据）。
10. **UI 不造假数据**：诊断页只能展示 `HealthMonitor`/`Feedback`/`RelayStats` 等真实采样；缺数据要显示"无数据"而不是 0。

---

## 9. 已知缺口与风险

| 编号 | 风险 | 影响 | 现状证据 | 建议动作 |
|---|---|---|---|---|
| R1 | 应用层完全未接线 | 产品不可用（只能跑测试/自检） | `er-cli` 为占位；无 agent 守护进程 | 先做"最小可运行 agent"：配置→登录→WS→选会话→握手→采集编码→发送 |
| R2 | 路径选择/中继降级缺失 | 对称 NAT 下无法连接 | `SessionRunner` 固定 `Dest::Direct` | 引入 `PathManager`：候选对探测 → 选路 → 失败切 relay |
| R3 | 控制面无法实时掐断数据面 | 撤销设备后旧会话仍可跑 | UDP 会话不查 hub/DB | 会话层定期校验（如每 30s 通过 WS 查询）或引入短时密钥轮换 |
| R4 | 票据/密码学双实现 | `er-crypto::ticket` 与 `er-server::ticket` 格式不同（详见 [security](security.md) 第 6 节） | 两处 `SessionTicket` 结构不同 | 统一为 `st1.payload.sig` 三段式，客户端只保留 `ticket_digest` |
| R5 | Android 能力位无法表达"仅观看" | 产品承诺靠文档约束 | `Capabilities` 无注入能力位 | 增加 `input_injection` / `view_only_host` 能力位 |
| R6 | `max_kbps` 不生效 | 自建中继成本不可控 | `relay.rs` 无令牌桶 | 每 tag 令牌桶 + 超限丢弃计数 |
| R7 | hub 无背压 | 慢客户端可撑爆内存 | `unbounded_channel` | 改有界 + 丢弃策略（presence 可丢，SessionState 不可丢） |
| R8 | 无指标导出 | 无法上生产监控 | 只有 `/healthz` | 增加 `/metrics`（Prometheus 文本） |
| R9 | 没有"撤销设备"接口，只有硬删除 | 用户无法保留审计痕迹地吊销设备；`ER-2003` 不可达 | `delete_device` 是 `DELETE`；`revoked` 无写入路径 | 增加 `POST /devices/:id/revoke`（置 `revoked=1` + 踢连接 + 保留行） |

---

## 10. 文档地图与维护约定

### 10.1 文档地图

| 文档 | 内容 | 与本文件的关系 |
|---|---|---|
| [client-architecture.md](client-architecture.md) | crate 依赖、线程/异步模型、Web 边界、FFI 计划、构建产物 | 展开本文第 1、2 节 |
| [server-architecture.md](server-architecture.md) | 模块、REST 路由表、WS 信令、SQLite 表、状态机、中继格式、容量估算、多实例演进 | 展开本文第 3、6 节与 4.2 的 ①③④ |
| [network-architecture.md](network-architecture.md) | 候选/STUN/打洞/选路/中继、可靠流、分片、重放、自适应、切换、指标定义 | 展开本文 4.2 的 ⑤⑥⑦ |
| [streaming-architecture.md](streaming-architecture.md) | 采集→编码→传输→解码→渲染、延迟预算、关键帧、码率、音频、Web 兜底、限制 | 展开本文 4.2 的 ⑦ 与第 7.3 节 |
| [security.md](security.md) | STRIDE、身份/指纹、配对码、票据、Noise、密钥派生、重放、权限位、路径沙箱、中继零知识、日志脱敏、密钥存储、未覆盖风险 | 展开本文第 3、8 节 |
| [../product/requirements.md](../product/requirements.md) | V1.0 范围、六平台承诺、非功能指标、验收标准、术语 | 本文第 5、7 节的"承诺"依据 |
| [../operations/deployment.md](../operations/deployment.md) | 本地启动、Docker（计划）、配置表、升级回滚、备份、监控、故障排查、带宽成本 | 本文第 7.1 节的运维面 |
| [decisions/](decisions/) | ADR-0001…0007 | 本文引用其决策，但不复述理由 |

### 10.2 维护约定

1. **状态表是活文档**：任何把"未实现"变成"已实现"的改动，必须在同一 PR 内更新第 7 节对应行，并附代码路径。
2. **不写未经验证的数字**：性能数字只允许出现在 [streaming-architecture.md](streaming-architecture.md) 与 [requirements.md](../product/requirements.md) 的"目标值/测量方法"里，且必须标"待实测"。
3. **常量必须与代码同步**：本文出现的 `RELIABLE_MAX_PAYLOAD=1100`、`MEDIA_HEADER_LEN=20`、窗口 64、RTO 180ms、重放窗口 1024 位等，改动时同步搜索全仓库文档。
4. **引用代码用相对路径 + 符号名**，不写行号（行号会漂移）。

### 10.3 变更记录

| 日期 | 变更 | 作者 |
|---|---|---|
| 2026-11-28 | 首版：按当前工作树逐文件核实后编写 | docs-arch |
