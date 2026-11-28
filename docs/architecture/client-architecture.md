# 客户端架构

> 上游文档：[总体架构](overview.md)。本文展开客户端侧（`crates/er-core` … `crates/er-agent` 与 `apps/web`）的 crate 依赖、平台适配、线程模型、Web 边界、移动端 FFI 计划与构建产物。
>
> 全部结论基于 2026-11-28 的工作树。与 [server-architecture](server-architecture.md) 的分工：控制面在那边，客户端只描述"我这一侧怎么跑"。

## 目录

- [1. 客户端由哪些东西组成](#1-客户端由哪些东西组成)
- [2. Rust crate 依赖图](#2-rust-crate-依赖图)
- [3. 各 crate 在客户端中的职责](#3-各-crate-在客户端中的职责)
- [4. 平台适配层](#4-平台适配层)
- [5. 线程与异步模型](#5-线程与异步模型)
- [6. 一次会话在客户端内部的运行形态](#6-一次会话在客户端内部的运行形态)
- [7. Web 客户端边界](#7-web-客户端边界)
- [8. 移动端 FFI 计划（未实现）](#8-移动端-ffi-计划未实现)
- [9. 构建产物与打包](#9-构建产物与打包)
- [10. 已知限制](#10-已知限制)

---

## 1. 客户端由哪些东西组成

客户端不是"一个 App"，而是**一套库 + 若干外壳**：

```
┌────────────────────────────── 外壳（现在都不存在，除 Web） ──────────────────────────────┐
│  macOS/Windows/Linux 桌面壳（计划：托盘 + 窗口 + 本地回环 Web UI）                          │
│  Android/iOS 壳（计划：Flutter + FFI）        CLI（er-cli，当前只打印版本）                │
└───────────────────────────────────────┬────────────────────────────────────────────────┘
                                        │ 调用 Rust API（未来：FFI / 本地 HTTP）
┌───────────────────────────────────────▼────────────────────────────────────────────────┐
│ 客户端核心库                                                                             │
│   er-agent  会话编排（握手、可靠流、媒体通道）                                             │
│   er-net    网络（候选/STUN/路径/中继/可靠流/媒体收发）                                     │
│   er-crypto 身份与加密（Noise、AEAD、票据、密钥存储）                                       │
│   er-media  采集/编码/解码（ffmpeg 子进程）                                                │
│   er-input  输入注入（平台后端）                                                           │
│   er-files / er-clipboard  数据服务                                                       │
│   er-proto / er-core  协议与基础设施                                                       │
└──────────────────────────────────────────────────────────────────────────────────────────┘
```

**当前现实**：只有 Web 外壳（`apps/web`，React 控制台）与库层存在。桌面/移动壳、托盘、安装包、自动更新都没有代码。

---

## 2. Rust crate 依赖图

### 2.1 真实依赖（来自各 `Cargo.toml`）

```
er-core        （无内部依赖）
   ▲
   ├── er-proto        → er-core
   ├── er-crypto       → er-core
   ├── er-media        → er-core, er-proto
   ├── er-files        → er-core, er-proto
   ├── er-input        → er-core, er-proto
   ├── er-clipboard    → er-core, er-proto
   ├── er-net          → er-core, er-proto, er-crypto
   ├── er-server       → er-core, er-proto   （不依赖 er-crypto/net/agent）
   ├── er-agent        → er-core, er-proto, er-crypto, er-net, er-files, er-clipboard, er-media, er-input
   └── er-cli          → er-core, er-proto, er-crypto, er-net, er-agent, er-files
```

说明：
- `er-cli` **已经**依赖 `er-agent`/`er-net`/`er-files`，说明它被设计成"能跑自检和会话"的入口，但目前 `main.rs` 只打印版本（`er_core::version::APP_VERSION`），属于未接线的壳。
- `er-server` 不依赖 `er-crypto`：票据签名/校验在 `er-server/src/ticket.rs` 里用 `hmac`+`sha2` 自行实现（这也是 [security](security.md) 第 6 节要讨论的双实现问题）。
- 没有 crate 依赖 `er-server`：客户端不可能"顺手"引用服务端类型。

### 2.2 允许与禁止的依赖方向

| 方向 | 允许 | 理由 |
|---|---|---|
| `er-agent` → 所有库 crate | ✅ | 编排层需要看到全部能力 |
| `er-net` → `er-crypto` | ✅（仅 AEAD 调用） | 数据报逐包加密 |
| `er-media` → `er-net` | ❌ | 媒体管线不关心传输；否则换传输会牵动编解码 |
| `er-files` → `er-net` | ❌ | 文件服务只产出 `FileMessage`/`ChunkHeader`，由会话层封帧 |
| `er-input` → `er-agent` | ❌ | 平台层不回引编排层 |
| 任意库 → `er-server` | ❌ | 客户端不编译控制面 |

---

## 3. 各 crate 在客户端中的职责

| crate | 客户端角色 | 关键类型 | 线程模型 | 状态 |
|---|---|---|---|---|
| `er-core` | 配置、错误码、ID、日志 | `ClientConfig`（含 `NetworkConfig`/`CaptureConfig`/`StreamConfig`/`AudioConfig`/`FileConfig`/`ClipboardConfig`/`InputConfig`/`LogConfig`/`ControlConfig`）、`ErrorCode`、`Id128` | 无状态 | 已实现 |
| `er-proto` | 全部线上类型 | `PeerMessage`、`Frame`、`MediaHeader`、`Feedback`、`FileOffer`、`ClipboardUpdate`、`InputEvent`、`Capabilities` | 无状态 | 已实现 |
| `er-crypto` | 设备身份、握手、记录层 | `DeviceIdentity`、`PeerHandshake`、`SessionKeys`、`RecordSender/Receiver`、`PacketSender/Receiver`、`ReplayWindow`、`SecretStore` | 纯 CPU，调用方线程 | 已实现 |
| `er-net` | 网络 | `candidate::gather`、`stun::query_any`、`ReliableSender/Receiver`、`MediaSender/Receiver`、`BitrateController`、`HealthMonitor`、`RelayClient` | `ReliableSender/Receiver` 无异步；`MediaSender` 需要 `tokio::net::UdpSocket` | 多数已实现，选路/降级未接 |
| `er-media` | 采集与编解码 | `FrameSource`、`MacFfmpegCapture`、`FfmpegEncoder`、`FfmpegDecoder`、`FfmpegAudioEncoder`、`ProbeReport` | **同步阻塞**，必须专用线程 | macOS 采集+编解码已实现 |
| `er-input` | 注入 | `InputSession`、`PlatformPoster`、`RateLimiter`、`DisplayLayout` | 同步；平台 API 需主线程/特定线程（见 4.3） | macOS 已实现 |
| `er-files` | 文件 | `FileSender`、`FileReceiver`、`run_sender`、`run_receiver` | 异步（`tokio::fs` + 64 KiB 缓冲流式 SHA-256；哈希在异步任务内计算，未走 `spawn_blocking`） | 已实现 |
| `er-clipboard` | 剪贴板 | `ClipboardSync`、`ClipboardBackend`、`ClipboardPermission` | 异步外壳 + `spawn_blocking` 包同步后端 | 已实现（仅文本/仅 macOS） |
| `er-agent` | 编排 | `establish`、`SessionHandle`、`SessionEvent`、`SessionRunner`、`selftest::run` | 一个 tokio 任务 + 若干 mpsc | 会话层已实现 |

---

## 4. 平台适配层

### 4.1 条件编译矩阵

| 能力 | macOS | Windows | Linux | Android | iOS | Web |
|---|---|---|---|---|---|---|
| 屏幕采集 | `capture/macos_ffmpeg.rs`（avfoundation） | 无（`backends.rs` 只探测 gdigrab） | 无（只探测 x11grab） | 无 | 无 | 无 |
| 合成源 | `capture/synthetic.rs`（所有平台编译，仅测试） | 同左 | 同左 | 同左 | 同左 | — |
| 编码 | ffmpeg：`h264_videotoolbox` → `libx264` | ffmpeg 候选：`h264_nvenc/qsv/amf/libx264`（未验证） | ffmpeg 候选：`h264_vaapi/nvenc/libx264` | 无 | 无 | 无 |
| 解码 | `FfmpegDecoder`（H.264） | 同左 | 同左 | 无 | 无 | 无（计划 WebCodecs） |
| 输入注入 | `backend/macos.rs`（CGEventPost） | `backend/windows.rs`（SendInput） | `backend/linux.rs`（uinput+evdev） | 无 | 无 | 不可用 |
| 剪贴板 | `backend.rs`（pbcopy/pbpaste） | `UnsupportedBackend` → `ER-9006` | 同 Windows | 无 | 无 | 受限 |
| 密钥存储 | 0600 JSON（`secrets.rs`） | 同左 | 同左 | 计划 Keystore | 计划 Keychain | 无 |

`er-input/src/backend/mod.rs` 对不支持的平台直接 `compile_error!`，所以"Android 编译 er-input"会在编译期失败——这是有意的：移动端不通过 `er-input` 注入。

### 4.2 能力探测而非硬编码

`er-media::backends::ProbeReport` 是本项目"不写死平台能力"的落点：

- 运行 `ffmpeg -version` 拿版本，`ffmpeg -encoders`/`-decoders` 拿清单，`-list_devices` 拿采集设备；
- `SCREEN_INPUT_FORMAT` 按平台常量：macOS `avfoundation`、Windows `gdigrab`、其他 `x11grab`；
- `H264_CANDIDATES` 按平台给出优先级顺序；
- `ProbeReport::cached()` 用 `OnceLock` 缓存，避免每次编码都 spawn 进程；
- `capability::apply_to_capabilities` 把探测结果写进 `Capabilities`，**空列表就表示"这台机器什么都做不了"**，不允许用假值填充。

注册设备时应发送探测后的 `Capabilities`，而不是 `Capabilities::baseline()`——后者只是占位（`os_version` 为空、编码器列表为空），代码注释明确写着"must never be sent as if it were probed"。

### 4.3 平台后端的线程亲和性

| 平台 | 约束 | 代码现状 |
|---|---|---|
| macOS CoreGraphics | `CGEventPost` 可在任意线程调用，但需要辅助功能授权；`has_permission()`/`request_permission()` 暴露给 UI | 已实现 |
| macOS pbcopy/pbpaste | 每次调用 spawn 一个子进程，阻塞；必须放 `spawn_blocking` | 已实现（`engine.rs` 里就是这么做的） |
| Windows SendInput | 需要与目标窗口同会话（Session 0 隔离问题）；UIPI 会静默失败 | 代码存在，未验证 |
| Linux uinput | 需要 `/dev/uinput` 写权限（root 或 uinput 组）；Wayland 需要 portal/libei | 代码存在，未验证 |
| Android/iOS | 无实现 | — |

---

## 5. 线程与异步模型

### 5.1 为什么 `er-media` 是同步的

`er-media` 的每次"取一帧 / 编一帧 / 解一帧"本质是**阻塞管道读写**：

- 采集：`ffmpeg -f avfoundation … -pix_fmt bgra -f rawvideo -` 的 stdout；
- 编码：往 `ffmpeg` stdin 写裸帧，从 stdout 读 Annex-B；
- 解码：往 `ffmpeg` stdin 写 Annex-B，从 stdout 读裸图。

把它包成 `async` 只会把阻塞调用挪进线程池，还多一层 future 开销。因此 `er-media/src/lib.rs` 明确写了"The crate is intentionally synchronous… Async callers (er-agent) should run a pipeline on a dedicated thread"。

**结论（必须遵守）**：每个采集/编码/解码实例占用**一个专用 OS 线程**（外加 ffmpeg 子进程与其内部线程）。一个典型的被控端会话至少需要：

| 线程/任务 | 归属 | 数量 | 说明 |
|---|---|---|---|
| tokio runtime worker | 进程级 | 默认（≈CPU 核数） | 网络、文件、剪贴板、WS |
| 采集线程 | `er-media` 调用方 | 1 | 驱动 `FrameSource::next_frame()` |
| 编码线程 | `er-media` 调用方 | 1 | 驱动 `Encoder::push_frame()` |
| 编码器读线程 | `FfmpegEncoder::start` 内部 | 1 | `read_nals` 从 stdout 切 NAL |
| 采集读线程 | `MacFfmpegCapture` 内部 | 1 | 从 stdout 切帧，经 `SyncSender` 交给采集线程 |
| 解码线程（主控端） | `er-media` 调用方 | 1 | 驱动 `Decoder::push_data()` |
| 解码器读线程 | `FfmpegDecoder` 内部 | 1 | 从 stdout 读 rawvideo |
| 会话任务 | `er-agent` | 1 | `SessionRunner::run`（`tokio::spawn`） |

设计约束：**采集/编码线程绝不 await**。它们把 `EncodedFrame` 通过 `tokio::sync::mpsc`（或 `blocking_send`）交给会话任务，会话任务负责分片与加密发送。

### 5.2 会话任务内部结构（`er-agent/src/session.rs`）

```
                       ┌──────────────── SessionRunner::run() ────────────────┐
  UdpSocket.recv_from ─► on_datagram()                                            │
        ▲                 ├─ MediaKind::Control → control_in.open → Ack? / ReliableReceiver
        │                 │                        → FrameReader → SessionEvent::ControlFrame
        │                 ├─ MediaKind::Video/Audio → MediaReceiver::push → SessionEvent::Video
        │                 └─ MediaKind::Handshake/Probe/Feedback → 忽略（由别处负责）
        │                                                                        │
  control_rx.recv() ─────► Frame::encode() → ReliableSender::enqueue              │
  video_rx.recv() ───────► MediaSender::send_frame(Video/Audio)                  │
  feedback_rx.recv() ────► MediaSender::send_feedback()                          │
  tick(10ms) ────────────► ReliableSender::poll(now) → send_control_body()        │
                           + 每 20ms 发一次 current_ack()                        │
                           + MediaReceiver::tick() 过期未完成帧                    │
                       └──────────────────────────────────────────────────────┘
```

关键细节（都能在代码里核对）：

- `tick` 周期 10ms；ACK 至多每 20ms 一次（`last_ack.elapsed() >= 20ms`）。
- 控制报文用独立 `PacketSender`/`PacketReceiver`，nonce 前缀固定 `[0xC0,0x01,0x00,0x00]`（出）与 `[0xC0,0x01,0x00,0x01]`（入），密钥按方向不同——所以前缀相同也不会 nonce 复用。
- 视频/音频共享 `media` 密钥，但音频前缀 = 媒体前缀末字节 `^ 0x01`。
- `session_tag` = `SessionId` 前 4 字节（大端）。
- 会话任务只接受来自 `self.remote` 的数据报，其他源直接丢弃。

### 5.3 通道容量与背压

| 通道 | 容量 | 满时行为 | 依据 |
|---|---|---|---|
| `SessionHandle.events` | 256 | `send` 会 await（背压到会话任务） | `mpsc::channel(256)` |
| `control_out` | 256 | 同上 | 同上 |
| `video_out` | 64 | 同上（≈1 秒 60fps 的缓冲） | `mpsc::channel(64)` |
| `feedback_out` | 16 | 同上 | `mpsc::channel(16)` |
| 可靠流 in-flight | 64 段 | `ReliableSender::poll` 停止发新段 | `ReliableConfig::window = 64` |
| 编码器待确认帧 | 90 | `push_frame` 返回 `ER-5005` | `MAX_PENDING_FRAMES = 90` |
| 采集帧队列 | `SyncSender`（`MacFfmpegCapture` 内） | 采集线程阻塞（丢帧由 OS/编码器决定） | 见 `macos_ffmpeg.rs` |

**注意**：`video_out` 满时阻塞的是"生产者"（采集/编码线程），而不是丢帧。若产品要求"宁可丢帧也不阻塞采集"，需要在会话层加"最新帧覆盖"策略（未实现）。

### 5.4 关闭顺序（必须按此顺序，否则会卡住）

1. 停止采集线程（`FrameSource::close`），避免继续往 `video_out` 写；
2. `Encoder::flush()` 取回残留 access unit（可选发送）；
3. 关闭 `SessionHandle` 的发送端（丢弃 handle），`SessionRunner` 的 `control_rx/video_rx` 返回 `None` → 任务返回；
4. 调用 `InputSession::release_all()`（被控端），避免修饰键卡住；
5. 落盘文件日志（`FileReceiver` 的 journal），再结束进程；
6. 通知控制面 `POST /sessions/:id/end`。

第 3 步之前的任何一步如果先 drop `SessionHandle`，`video_out.send` 会立刻返回错误，采集线程会看到一个"会话已关闭"的错误——这是可接受的，但要在 UI 上区分"正常结束"与"异常"。

---

## 6. 一次会话在客户端内部的运行形态

### 6.1 被控端（Host）

```
[控制面 WS] ──IncomingSession/Approve──► 编排层（未实现）
                                            │ 拿到 ticket + 对端候选
                                            ▼
                          candidate::gather + stun::query_any
                                            │ 提交候选（REST/WS）
                                            ▼
                          er_agent::establish(Role::Host, …)
                              │ Noise 握手（responder）
                              ▼
        ┌────────────── SessionHandle ───────────────┐
        │ events ← 控制帧（Input/Clipboard/End）        │
        │ video_out → 编码后的 access unit             │
        └───────┬───────────────────────┬────────────┘
                │                       │
     InputSession::apply()      FfmpegEncoder::push_frame()
     （er-input，同步）           （er-media，同步线程）
                │                       ▲
                │                MacFfmpegCapture::next_frame()
                │                       ▲
                │                 （采集线程，同步）
                ▼
        本机桌面（CGEventPost）
```

现状：这条链路**每一段都有实现，但没有"编排层"把段连起来**。`selftest::run` 演示了如何用两秒代码把它们串起来（回环、假身份、假票据）。

### 6.2 主控端（Controller）

```
[控制面 WS] ──SessionState{approved}──► 编排层（未实现）
                                            │ ticket + 候选
                                            ▼
                          er_agent::establish(Role::Controller, …)（initiator）
                                            ▼
                    SessionEvent::Video(ReceivedFrame) ──► FfmpegDecoder::push_data
                                                                   │
                                                                   ▼
                                                          DecodedFrame（BGRA/NV12）
                                                                   │
                                                                   ▼
                                                          渲染（未实现）
        用户输入 ──► InputEvent ──► SessionHandle::send_json(PeerMessage::Input)
```

现状：解码库可用（`pipeline_e2e` 有真实编解码往返），**渲染与输入捕获（采集本机键鼠）都没有代码**。

---

## 7. Web 客户端边界

### 7.1 能做什么 / 不能做什么（与平台能力一致）

| 能力 | Web | 依据 |
|---|---|---|
| 登录/注册/刷新令牌 | ✅ 已实现 | `apps/web/src/api/http.ts`、`store/auth.ts` |
| 设备列表/详情/改名/信任/删除 | ✅ 已实现 | `pages/DevicesPage.tsx`、`DeviceDetailPage.tsx` |
| 发起/审批/拒绝/结束会话 | ✅ 已实现 | `pages/SessionPage.tsx`、`components/HostApprovalModal.tsx` |
| WS 信令 + 在线状态 | ✅ 已实现 | `api/ws.ts`（`SignalSocket`、`FrameDecoder`） |
| 网络诊断（候选/RTT/中继） | ✅ 已实现（展示控制面数据） | `pages/DiagnosticsPage.tsx` |
| 剪贴板设置页 | ✅ 已实现（配置项，不含实际同步） | `pages/ClipboardPage.tsx` |
| 文件传输 | ⚠️ UI 在，接口不存在 | `api/transfer.ts` 请求 `/sessions/:id/files`，服务端无此路由 |
| 观看远端画面 | ❌ 未实现 | 无 `RTCPeerConnection`/`VideoDecoder` |
| 向本机注入键鼠 | ❌ 不可能 | 浏览器沙箱无 API（见 [platform-capability](../research/platform-capability.md) 第 7 节） |
| 作为被控端 | ❌ 不做 | 浏览器不能采集别的设备 |

### 7.2 前端结构（真实文件）

| 层 | 文件 | 说明 |
|---|---|---|
| 传输 | `api/http.ts` | `fetch` 封装、`Authorization` 注入、401 自动刷新、`ApiError` |
| 契约 | `api/types.ts` | 手工对齐 `er-proto` 的 TS 类型（`SessionState`、`SessionPermissions`、`SignalServerToClient`…） |
| 错误 | `api/errors.ts` | `ER-xxxx` → 用户可读文案；未知码必须原样显示 |
| 信令 | `api/ws.ts` | `Frame` 编解码（magic `ER`、kind 7、8 字节头）、心跳、重连 |
| 状态 | `store/{auth,devices,files,health,prefs,toasts,webDevice,ws}.ts` | zustand |
| 会话状态机 | `lib/sessionMachine.ts` | 前端侧的状态派生（与服务端状态机对齐，不替代它） |
| 权限 | `lib/permissions.ts` | `SessionPermissions` 位图 ↔ UI 勾选 |
| 页面 | `pages/*.tsx` | 登录、设备、设备详情、会话、文件、剪贴板、诊断、历史、设置、账户 |
| 测试 | `tests/*.test.ts`、`playwright.config.ts` | vitest 单测 + Playwright e2e |

### 7.3 Web 为什么不能注入输入

三条独立原因，任一条都成立：

1. 浏览器没有向操作系统注入键鼠的 API（`platform-capability` 第 7.1 节"输入注入到本机：不可用"）。
2. 即使有，页面也无法获得"目标窗口"概念——它只有一个 canvas。
3. 安全模型上，任何"网页可控制本机"的能力都会被浏览器厂商视为漏洞。

因此 Web 端的产品定位是**管理 + 只读观看（计划）**，不是"完整客户端"。ADR-0001 也是这么写的。

### 7.4 若要做 Web 观看（未实现，计划）

最小可行路径（按代价排序）：

| 方案 | 延迟 | 复杂度 | 依赖 | 备注 |
|---|---|---|---|---|
| WebSocket 传 `FrameKind::Video` → WebCodecs 解码 | 中 | 低（复用现有 WS） | Chromium 系支持好，Safari 需 16.4+ | 需要服务端做"UDP↔WS 桥"或让被控端直连 WS，二者都要新增网关 |
| WebTransport + WebCodecs | 低 | 高 | HTTP/3、证书、浏览器支持差异 | 与现有 UDP 数据面最接近（datagram 语义） |
| WebRTC（另起一条媒体通道） | 低-中 | 高 | 需引入 ICE/DTLS/SRTP 栈 | 与自研握手/密钥体系重复 |

无论哪条，都必须：HTTPS、显式用户手势、不可持久授权、接受"解码能力不可控"。

---

## 8. 移动端 FFI 计划（未实现）

**状态：零代码。** 下面是设计约束，供后续实现时对齐，不要当成现状。

### 8.1 壳与核的分工

| 层 | 技术 | 负责 |
|---|---|---|
| UI | Flutter（Dart） | 页面、导航、权限引导弹窗、设备列表 |
| 平台通道 | Kotlin/Swift | MediaProjection / VideoToolbox / MediaCodec 的会话对象、生命周期、前台服务、TCC 授权 |
| 核心 | Rust（`er-agent` + 库） | 协议、加密、网络、文件、剪贴板、状态机 |
| 解码 | 平台原生 | 移动端不用 ffmpeg 子进程（不允许随包分发可执行文件），由平台通道把 `EncodedFrame` 交给 MediaCodec/VideoToolbox |

### 8.2 FFI 草案（C ABI，经 `cdylib`）

```c
// 生命周期
ErHandle* er_create(const char* config_json);       // 返回不透明句柄
void      er_destroy(ErHandle*);
int32_t   er_poll(ErHandle*, ErEvent* out);         // 非阻塞拉事件，0=无事件
// 控制
int32_t   er_login(ErHandle*, const char* email, const char* password);
int32_t   er_connect(ErHandle*, const char* session_id);
int32_t   er_send_input(ErHandle*, const uint8_t* ev, size_t len);   // protobuf/JSON
// 媒体（由壳喂数据）
int32_t   er_push_video(ErHandle*, const uint8_t* au, size_t len, int64_t pts_us);
int32_t   er_on_decoded(ErHandle*, int64_t pts_us);                 // 回传渲染完成时间
```

设计要点：
- **不做回调进 Dart**：统一"拉事件"模型（`er_poll`），避免跨语言回调的线程与生命周期问题。
- **字符串全 UTF-8**，错误用 `int32_t`（`ErrorCode::number()`），文案由壳侧映射。
- 句柄内部固定一个 tokio runtime；`er_poll` 从事件队列取，不阻塞。
- 媒体数据用"借用 + 拷贝一次"（`push_video` 立即拷贝进 Rust，返回后壳可复用 buffer）。

### 8.3 移动端硬限制（决定了产品承诺）

| 限制 | 影响 | 来源 |
|---|---|---|
| Android 输入注入需 `INJECT_EVENTS`（signature 级） | **Android 被控仅观看** | AOSP AndroidManifest（research 文档 [D04]） |
| Android MediaProjection 每次会话需用户同意，前台服务类型必须为 `mediaProjection` | 被控必须"用户主动发起" | research [D01][D02] |
| iOS 后台即挂起、无开机自启 | iOS 只能做前台主控 | research [I07] |
| iOS 被控需 ReplayKit 广播扩展（iOS 27 弃用） | **iOS 不做被控** | research [I01][I02] |

---

## 9. 构建产物与打包

### 9.1 workspace 现状

| 项 | 值 | 来源 |
|---|---|---|
| workspace 版本 | `0.1.0` | `Cargo.toml` `[workspace.package]` |
| edition / MSRV | `2021` / `1.82` | 同上 |
| license | `Apache-2.0` | 同上 |
| resolver | `2` | 同上 |
| 工具链 | `stable` + rustfmt + clippy | `rust-toolchain.toml` |
| CI 工具链 | `1.95`（`dtolnay/rust-toolchain`） | `.github/workflows/ci.yml` |
| dev profile | `debug=0`、`incremental=false`、依赖 `opt-level=1` | `Cargo.toml` |
| release profile | `opt-level=3`、`lto="thin"`、`codegen-units=1`、`strip=true` | 同上 |

### 9.2 可执行目标

| 目标 | 包 | 当前行为 | 说明 |
|---|---|---|---|
| `er-server` | `crates/er-server`（`main.rs`） | 完整控制面 | `--config <path>` 或 `-c`；`--help` |
| `er-cli` | `crates/er-cli`（`main.rs`） | 打印 `easyremote <version>` | 依赖已包含 `er-agent`/`er-net`/`er-files`，等待接线 |

`er-server` 是唯一"能真正运行"的二进制。客户端**没有可运行的二进制**，这是客户端交付的最大缺口。

### 9.3 外部依赖

| 依赖 | 用途 | 分发影响 |
|---|---|---|
| `ffmpeg`（≥5.0） | 采集/编解码 | 必须声明；建议随包分发 LGPL 构建并附许可；缺失时能力探测为空，会话应拒绝视频 |
| `pbcopy`/`pbpaste` | macOS 剪贴板 | 系统自带 |
| SQLite（bundled） | 仅服务端 | `rusqlite` 的 `bundled` 特性，静态编译 |
| opus（libopus） | CI 里安装 `libopus-dev`/`brew opus` | 通过 ffmpeg 使用 `libopus`，若系统 ffmpeg 不带则回退 AAC |

### 9.4 打包（全部未实现）

| 平台 | 计划形态 | 关键前置 |
|---|---|---|
| macOS | `.app` + Developer ID 签名 + 公证；`SMAppService` 登录项 | 需 Xcode 与开发者账号；TCC 引导页 |
| Windows | MSI/MSIX + 代码签名；服务+用户态两段式 | 需证书；Session 0 拆分 |
| Linux | `.deb`/`.rpm`/AppImage + systemd user unit | Flatpak 需额外 socket/device 权限 |
| Android | AAB（Play）+ APK（国内商店） | 前台服务类型声明、隐私政策 |
| iOS | IPA（App Store） | App Review 2.5.x、无后台常驻 |
| Web | 静态资源 + HTTPS | 无原生依赖 |

---

## 10. 已知限制

| 编号 | 限制 | 影响 | 计划 |
|---|---|---|---|
| C1 | 无应用入口（无 agent 守护进程） | 客户端不可用 | 先做"单文件 agent"：读 `ClientConfig` → 登录 → WS → 会话 |
| C2 | 无渲染/输入捕获 | 主控端无法真正"用" | 桌面壳（macOS 先做：Metal/NSView + CGEventTap） |
| C3 | 采集/编码只支持 macOS | 其他平台不能当被控 | Windows DXGI+MF、Linux XShm/portal+VAAPI |
| C4 | 剪贴板仅文本、仅 macOS | 跨平台承诺打折 | Win32 Clipboard / X11 selection |
| C5 | `er-media` 只有 H.264 | 高分辨率高帧率下码率效率不足 | HEVC/AV1（编码器探测已按平台列候选，只需放开能力上报） |
| C6 | 无自更新 | 版本碎片 | 发布清单 + 差分更新（服务端 `/version` 已能返回版本） |
| C7 | Web 无观看 | Web 只能管理 | 见 7.4 |
| C8 | 移动端零代码 | 六平台承诺未兑现 | 见第 8 节 |

---

## 附：客户端关键常量速查

| 常量 | 值 | 位置 |
|---|---|---|
| `PROTOCOL_VERSION` | 1 | `er-core/src/version.rs` |
| `MAX_FRAME_LEN` | 8 MiB | `er-proto/src/framing.rs` |
| `RELIABLE_MAX_PAYLOAD` | 1100 | `er-net/src/reliable.rs` |
| `ReliableConfig::window` | 64 | 同上 |
| `ReliableConfig::rto` | 180 ms | 同上 |
| `ReliableConfig::max_retries` | 12 | 同上 |
| `MEDIA_HEADER_LEN` | 20 | `er-proto/src/media.rs` |
| `MAX_DATAGRAM` | 1200 | 同上 |
| `MAX_FRAGMENTS` | 4096 | 同上 |
| `REASSEMBLY_TIMEOUT_MS` | 250 | 同上 |
| `REPLAY_WINDOW_BITS` | 1024 | `er-crypto/src/record.rs` |
| `MAX_PENDING_FRAMES` | 90 | `er-media/src/encode.rs` |
| `MAX_TEXT_BYTES`（剪贴板） | 512 KiB | `er-proto/src/clipboard.rs` |
| `DEFAULT_CHUNK_SIZE`（文件） | 256 KiB | `er-files/src/receiver.rs` |
| `DEFAULT_MAX_FILE_SIZE` | 16 GiB | 同上 |
| 输入限速 | 1000 eps / burst 250 | `er-input/src/rate.rs` |
| 剪贴板轮询 | 500 ms（库）/ 400 ms（`ClientConfig` 默认） | `er-clipboard/src/config.rs`、`er-core/src/config.rs` |
| 握手超时 | 5 s，最多 12 次 | `er-agent/src/session.rs` |
