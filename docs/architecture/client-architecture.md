# 客户端架构（2026-11-29 重写）

> 对齐 [需求基线 V2.0](../product/requirements.md) 第 2、5、7 节。
> 决策：[ADR-0009](decisions/0009-fork-upstream-stack.md)（上游二开）、[ADR-0010](decisions/0010-client-stack-flutter.md)（Flutter）、
> [ADR-0012](decisions/0012-client-hardening.md)（客户端不可信）。
>
> 核实基准：2026-11-29 工作树。

## 0. 一页结论

客户端 = **Flutter 外壳 + Rust 核心**。Dart 只画界面；协议、鉴权、网络、解码、文件与剪贴板全在 Rust。

| 关注点 | 主路径 | legacy（保留不扩展） |
|---|---|---|
| 组网 | `er-mesh`（EasyTier 进程内） | `er-net`（自研 STUN/打洞/可靠流） |
| 串流 | `er-stream`（moonlight-common-c）+ Sunshine | `er-media`（ffmpeg 采集编码） |
| 会话编排 | GameStream + 服务端下发的建连参数 | `er-agent`（Noise 会话） |
| 输入注入 | **Sunshine 自己做** | `er-input` 的注入后端 |
| 文件 / 剪贴板 | 虚拟网内的独立数据服务（见 §6.3） | `er-files`/`er-clipboard` 走 legacy 控制流 |

## 0.1 实现现状（2026-11-29）

| 层 | 状态 | 位置 |
|---|---|---|
| Flutter 工程 | ✅ 已建 | `apps/client`（`flutter analyze` 0 issue、28 条用例） |
| 页面：登录（含验证码） | ✅ | `lib/pages/login_page.dart` |
| 页面：设备列表（在线/策略/设备码） | ✅ | `lib/pages/devices_page.dart` |
| 页面：连接中（三方式状态机） | ✅ | `lib/pages/connect_page.dart` + `lib/state/connect_machine.dart` |
| 页面：设置 / 诊断 / 历史 | ✅ | `settings_page.dart` / `diagnostics_page.dart` / `history_page.dart` |
| 页面：权限引导 | ✅ | `permissions_page.dart`（探测来自 `er-sunshine::permissions`） |
| 页面：全屏远控 | ⛔ 待 T2 | 依赖原生纹理插件 |
| Rust 门面 | ✅（不含 FRB 代码生成） | `crates/er-client-api` |
| 纹理插件（D3D11/IOSurface/SurfaceTexture） | ⛔ 待做 | 唯一必须自研的图形代码 |
| 托盘 / 自启 / 打包 | ⛔ 待做 | 平台原生 |

**错误呈现**：Dart 侧只按 ER 码渲染中文文案（`lib/api/errors.dart`），未知码显示「未知错误（ER-xxxx）」并带 request_id，不暴露服务端原文。
码取自响应体的 `er_code`（`ER-xxxx`）；老服务端没有该字段时退回 `code`（SCREAMING_SNAKE 名），此时会落到「未知错误」——这正是加 `er_code` 的原因。

**安全姿态**：release 用 `lto=thin` + `strip` + `codegen-units=1`；控制面地址由 `--dart-define=ER_API_BASE` 构建期注入，源码不硬编码；`er-client-api::security_posture` 检测调试器与符号（只上报，不阻断）。

## 1. 组成

```
┌──────────────────── Flutter 应用（Windows / macOS / Android）────────────────────┐
│ 页面：登录 · 设备列表 · 连接中 · 全屏远控 · 设置 · 诊断                            │
│ 托盘：常驻、连接申请弹窗、一键暂停被控、状态提示                                    │
│ 视频：Texture ← 原生 GPU surface（D3D11 / IOSurface / SurfaceTexture）             │
└───────────────────────────────┬──────────────────────────────────────────────────┘
                                │ flutter_rust_bridge（命令 / 流 / 裸指针帧）
┌───────────────────────────────▼──────────────────────────────────────────────────┐
│ Rust 核心                                                                         │
│   er-client-api（已建）：bridge 门面，聚合下面所有能力                              │
│   er-stream      moonlight-common-c 源码编译 + FFI（拉流、输入、统计）              │
│   er-pairing     GameStream 配对（按 Sunshine nvhttp.cpp 实现）                    │
│   er-sunshine    托管 Sunshine 子进程（采集/编码/推流由它做）                       │
│   er-mesh        EasyTier 进程内组网                                               │
│   er-files / er-clipboard  文件与剪贴板引擎                                        │
│   er-core / er-proto       错误码、ID、配置、线格式                                 │
└──────────────────────────────────────────────────────────────────────────────────┘
```

## 2. crate 依赖图（来自各 `Cargo.toml`）

```
er-core （无内部依赖）
 ├── er-proto        → er-core
 ├── er-crypto       → er-core
 ├── er-pairing      → er-core
 ├── er-sunshine     → er-core
 ├── er-files        → er-core, er-proto
 ├── er-input        → er-core, er-proto
 ├── er-clipboard    → er-core, er-proto
 ├── er-mesh         → er-core（+ easytier-ffi，进程内）
 ├── er-stream       → er-core, er-pairing（+ moonlight-common-c 编译产物）
 ├── er-media        → er-core, er-proto                      [legacy]
 ├── er-net          → er-core, er-proto, er-crypto            [legacy]
 ├── er-agent        → er-core, er-proto, er-crypto, er-net,
 │                     er-files, er-clipboard, er-media, er-input   [legacy]
 ├── er-server       → er-core, er-proto（+ axum / sqlx / redis）
 ├── er-daemon       → er-core, er-proto, er-crypto, er-net, er-agent, er-mesh,
 │                     er-media, er-files, er-clipboard, er-input
 ├── er-hostd        → er-daemon, er-sunshine, er-agent, er-media, er-input, er-clipboard
 ├── er-control      → er-daemon, er-stream, er-pairing, er-agent, er-files, er-clipboard
 └── er-cli          → er-core, er-proto, er-crypto, er-net, er-agent, er-files, er-media
```

**依赖规则**：`er-core` 不依赖任何人；库 crate 不依赖 `er-server`；客户端不编译服务端代码。

## 3. 各 crate 在客户端中的职责

| crate | 职责 | 状态 |
|---|---|---|
| `er-core` | ID、错误码、配置模型、日志与脱敏 | 主干 |
| `er-proto` | REST/WS 契约、对等消息、媒体头、文件块、输入事件 | 主干（对等/媒体部分 legacy） |
| `er-crypto` | 设备身份、密钥存储、AEAD 原语 | 主干（Noise 会话 legacy） |
| `er-pairing` | GameStream 配对协议（salt+PIN → AES → 挑战 → 证书） | **主路径** |
| `er-stream` | moonlight-common-c 编译 + 绑定；拉流、输入、统计 | **主路径** |
| `er-control stream` | MJPEG 验证壳，只用于调试握手/解码/输入链路 | 调试（P8 后标 legacy） |
| `er-sunshine` | 定位/启动/托管 Sunshine 子进程，注入配置，读本地状态 | **主路径**（待改源码构建） |
| `er-mesh` | EasyTier 实例管理：配置生成、启动、停止、状态 | **主路径** |
| `er-files` | 分块传输、断点续传、SHA-256 校验、路径沙箱 | 可用 |
| `er-clipboard` | 文本同步、去重、回环抑制、权限闸门 | 可用 |
| `er-input` | HID 映射表、坐标几何、限速 | **映射表复用**；注入后端在 GameStream 路径下由 Sunshine 承担 |
| `er-media` | ffmpeg 采集/编码/解码 | legacy |
| `er-net` | STUN、候选、打洞、可靠流、媒体分片 | legacy |
| `er-agent` | Noise 会话编排、WS 媒体桥 | legacy |
| `er-daemon` | 双端运行时（采集→编码、解码统计）、节点公共逻辑 | 过渡形态 |
| `er-hostd` / `er-control` | 命令行主机/控制端 | 过渡形态，功能并入 Flutter 客户端后退役 |
| `er-cli` | `doctor` / `selftest` 诊断 | 保留 |

## 4. Flutter ↔ Rust 分工

| 层 | 放什么 | 不放什么 |
|---|---|---|
| Dart | 页面、状态管理、动画、本地偏好、错误文案展示 | 协议解析、鉴权、密钥、解码、权限判定 |
| bridge | 命令（登录、列设备、建会话）、流（连接状态、帧元数据、日志）、裸指针帧 | 业务规则 |
| Rust | HTTP/WS 客户端、EasyTier 实例、Sunshine 托管、GameStream、解码回调、输入编码、文件/剪贴板、凭据存储 | UI 布局、文案 |

**理由**：Dart 的字符串与结构比 Rust 好提取（ADR-0012）；协议与判定放 Rust，逆向成本更高。

## 5. 平台适配

| 能力 | Windows | macOS | Android |
|---|---|---|---|
| 视频表面 | D3D11 shared texture → Flutter GPU surface | Metal / IOSurface → Flutter GPU surface | SurfaceTexture → Flutter Texture |
| 输入采集 | 原生窗口消息 + 相对鼠标锁定 | NSView 事件 + CGAssociateMouseAndMouseCursorPosition | 触摸手势 + 软键盘 |
| 托盘 | 系统托盘（tray_manager） | 菜单栏（NSStatusItem） | 前台服务通知 |
| 自启 | 注册表 Run / 计划任务 | SMAppService | 不做（系统限制） |
| 权限 | UIPI（同权限级才能注入管理员窗口） | 屏幕录制 + 辅助功能 | 前台服务 + 通知权限 |
| 打包 | MSIX / Inno + Authenticode | .app + dmg + 公证 | AAB / APK + v2 签名 |

**Sunshine 作为 sidecar**：随安装包分发（从 `third_party/` 源码构建），由客户端拉起与托管；
用户不需要单独安装 Sunshine，也看不到它的 Web UI（ADR-0009 红线）。

## 6. 一次连接在客户端内的流程

### 6.1 启动

1. 读本地凭据（设备身份、设备令牌）；
2. `GET /client/bootstrap` 拿接入点、EasyTier 入网配置、串流参数模板、版本与功能开关；
3. `er-mesh` 启动 EasyTier 实例（用户无感，无网络设置界面）；
4. 连 `/api/v1/ws`，上报 presence。

### 6.2 发起连接

1. 用户在设备列表点"连接"（或输入 9 位设备码）；
2. `POST /sessions`，按被控端策略走验证码 / 免密 / 等弹窗；
3. approved 后拿到一次性建连参数（对端虚拟 IP、串流端口、配对 PIN）；
4. 首次连接：`er-pairing` 用 PIN 完成配对；之后凭证书直连；
5. `er-stream` 拉流 → 解码回调 → Flutter 纹理上屏；
6. 输入：Flutter 捕获 → Rust 编码 → moonlight-common-c 发送。

### 6.3 文件与剪贴板（独立通道）

**现状（2026-11-29）**：服务端部分已落地在 `crates/er-data`：

| 能力 | 状态 | 位置 |
|---|---|---|
| 会话级数据令牌（`dt1`） | ✅ | `er-proto::data_token` + `POST /sessions/:id/data-token` |
| 会话密钥下发（只给被控端） | ✅ | `GET /sessions/:id/data-secret` |
| 来源网段校验 | ✅ | `DataState::source_allowed`（未配网段只放行回环） |
| 文件上传/续传/取消 | ✅ | `er-data::files`（沙箱 + `er-files` 引擎校验文件名与摘要） |
| 剪贴板读写 + 回环抑制 + 默认只读 | ✅ | `er-data` 的 `/v1/clipboard` |
| 审计（不含内容） | ✅ | `FileAuditEvent` + `with_audit` |
| 1 GiB 实测 | ⏳ | 已用 2 MiB × 32 片验证链路，1 GiB 待真机 |


GameStream 协议里没有文件传输与剪贴板，所以这两项走**虚拟网内的独立数据服务**：

- 被控端在虚拟 IP 上开一个仅监听虚拟网的小服务（TCP/HTTP），由会话令牌鉴权；
- 主控端用同一会话令牌访问；
- 优点：不依赖 GameStream 扩展，也不经过我方服务器；
- 现状：`er-files`/`er-clipboard` 仍跑在 legacy 控制流上，接入这条通道是待办（G32）。

### 6.4 断开

任一端结束 / 超时 / 网络中断 → 服务端落审计；客户端释放纹理与解码器，保持 EasyTier 实例。

## 7. 构建产物与打包

| 平台 | 产物 | 附带 |
|---|---|---|
| Windows | MSIX 或 Inno 安装包（Authenticode 签名） | Sunshine 源码构建产物、VC 运行库 |
| macOS | .app + dmg（Developer ID + 公证） | Sunshine 产物、权限引导页 |
| Android | AAB（商店）+ APK（侧载），v2 签名 | 无 sidecar |

**体积预期**：Flutter 引擎 + Sunshine + 解码库，约 40–60 MB（对比旧 WebView 壳 ~10 MB）。

## 8. 已知限制

| 编号 | 限制 | 计划 |
|---|---|---|
| C1 | 无 Flutter 客户端 | 建 `apps/client` + `er-client-api`（G22） |
| C2 | 无解码渲染与输入采集 | 三平台纹理插件（G22） |
| C3 | Sunshine 仍拉外部二进制 | 源码构建（G13） |
| C4 | 文件/剪贴板未接独立通道 | G32 |
| C5 | 无自动更新 | 服务端下发 `min_version` + 客户端更新器（F14） |
| C6 | 移动端只有旧 WebView 壳 | Flutter 同一套代码出 Android 主控（G23） |
| C7 | 无托盘/自启/连接弹窗 | Flutter 壳能力（G24） |

## 9. 附录：legacy 自研会话（已废弃）

2026-11-29 之前客户端是"Rust 核心 + 自研 Noise/UDP 会话 + 网页壳"：

- `er-agent::session` 做 Noise XX 握手、可靠控制流、媒体通道；
- `er-net` 做候选收集、打洞、分片、NACK、码率控制；
- `er-media` 用 ffmpeg 子进程采集与编解码；
- 主控端界面是浏览器 canvas（WebCodecs），经服务端 WS 媒体桥取流。

这套东西有测试、能跑，但**不是产品形态**：没有硬解直通、没有托盘、没有移动端。
保留原因：`er-files`/`er-clipboard` 仍复用它的一部分；`er-cli selftest` 用它做回环自检。
**不再扩展、不再作为验收依据。**
