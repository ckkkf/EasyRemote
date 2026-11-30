# ADR-0010：桌面与移动客户端技术栈选 Flutter（对比 Tauri 2）

* 状态：已接受
* 日期：2026-11-29
* 影响：`apps/desktop`（Swift 壳）、`apps/desktop-windows`（Edge --app）、`apps/android`（WebView 壳）全部退役，
  由一套 Flutter 应用取代；`apps/web` 降级为服务端自带的管理台，不再承担客户端职责。

## 背景

拍板后的客户端要同时满足：Windows/macOS **被控 + 主控**、Android **主控**、
硬解直通渲染、相对鼠标锁定、手柄、常驻托盘、开机自启、自动更新，并且核心逻辑已经是 Rust（`er-*` 19 个 crate）。

候选只有两个现实选项：Tauri 2（WebView + Rust）与 Flutter（自绘 + FFI）。
第三个选项（egui/Slint 纯 Rust GUI）因消费级视觉与控件生态不足，不进入比较。

## 判据与打分

| 判据 | 权重 | Tauri 2 | Flutter | 说明 |
|---|---|---|---|---|
| 视频硬解直通 | **高** | 需在 WebView 之上/之下叠原生子窗口（Windows child HWND + D3D11 swapchain、macOS NSView + Metal），桌面可行但非主流 | 嵌入层原生提供 GPU surface 纹理注册（Windows/macOS 的 GPU surface descriptor；Android 走 SurfaceTexture/SurfaceProducer），三平台都是官方路径 | 这是产品的命门，权重最高 |
| Android 主控 | **高**（已拍板要做） | 移动端本质是 WebView 套壳，原生视频表面与 WebView 的层级/触摸竞争要额外处理，先例极少 | 官方支持，`Texture` 组件 + 手势体系成熟 | 移动端是硬需求后，这项直接决定选型 |
| 与 Rust 核心对接 | 高 | 走 command/IPC（JSON 序列化），视频帧这种高频二进制不适合 | `flutter_rust_bridge` 支持回调与流，帧可传裸指针/零拷贝 | 我们的核心全在 Rust |
| 桌面壳能力（托盘/自启/更新/单实例） | 中 | 官方插件齐全（tray-icon、autostart、updater） | 社区插件（tray_manager、launch_at_startup、window_manager、auto_updater），够用但质量参差 | 被控端要常驻托盘 |
| 现有 UI 资产复用 | 低 | React 控制台可部分复用 | 全部重写 | **客户端 UI 本来就要重做**（托盘、全屏、快捷键、手势，交互模型完全不同），所以这项优势被高估 |
| 包体与冷启动 | 低 | 小（复用系统 WebView） | 大（自带引擎，+15–20 MB） | 对远控产品不构成决策因素 |
| 团队学习成本 | 中 | 零（TypeScript + Rust） | 需要学 Dart | 真实成本，但不是决定性的 |
| 同类产品先例 | 中 | 少见 | **RustDesk**：Flutter UI + Rust 核心 + 自绘视频纹理，与本项目结构几乎同构 | 有先例意味着坑已被踩过一遍 |

## 决策

**选 Flutter。**

三条决定性理由：

1. **视频表面**：Flutter 在三个目标平台都有官方的原生纹理注册路径，而 Tauri 在桌面要自己叠原生窗口、在 Android 要处理 WebView 与原生表面的层级，属于自找麻烦。
2. **Android 主控是硬需求**：一旦移动端进 V1，Tauri 的移动端形态（WebView 套壳）就不合适了。
3. **Rust 桥接**：视频帧、输入事件都是高频二进制，`flutter_rust_bridge` 的流式回调比 Tauri 的 JSON IPC 合理得多。

**不采纳"Tauri 桌面 + Flutter 移动"双栈**：两套 UI、两套构建、两套壳能力，人力翻倍；
只有在"桌面必须复用现有 Web 资产"时才值得，而我们的客户端界面本来就要重做。

## 落地形态

```
┌──────────────────── Flutter App（Windows / macOS / Android）────────────────────┐
│ 页面：登录 / 设备列表 / 连接中 / 全屏远控 / 设置 / 诊断                          │
│ 托盘：常驻，被控端"连接申请"弹窗、状态提示、暂停被控                          │
│ 视频：Flutter Texture ← 原生 GPU surface（Windows D3D11 / macOS IOSurface /     │
│       Android SurfaceTexture），由 er-stream 解码回调喂帧                       │
└───────────────────────────────┬───────────────────────────────────────────────┘
                                │ flutter_rust_bridge（命令 + 流 + 裸指针帧）
┌───────────────────────────────▼───────────────────────────────────────────────┐
│ Rust 核心：er-server 客户端 / er-stream（moonlight-common-c）/ er-pairing      │
│            er-mesh（EasyTier）/ er-sunshine（托管 Sunshine 子进程）            │
└───────────────────────────────────────────────────────────────────────────────┘
```

## 后果

* `apps/desktop`（Swift）、`apps/desktop-windows`（.cmd）、`apps/android`（WebView 壳）**已于 2026-11-29 删除**；
  它们的唯一遗产是"菜单栏/托盘 + 拉起 hostd"的经验，搬进 Flutter。
* 需要新增：`apps/client`（Flutter 工程）、Rust 侧 `er-client-api`（flutter_rust_bridge 的桥接 crate）。
* 需要新增三套原生视频纹理插件（Windows/macOS/Android），这是本项目**唯一必须自研**的图形代码，
  实现方式对照 moonlight-qt 的 `video/` 与 RustDesk 的 texture 注册。
* `apps/web` 只做管理台，不再需要 WebCodecs 解码路径（`mediaBridge.ts` 标记 legacy）。
* CI 要加 Flutter SDK 与三平台构建；包体从 ~10 MB 涨到 ~40 MB。

## 未采纳

| 方案 | 为什么不选 |
|---|---|
| Tauri 2 单栈 | 视频表面与 Android 移动端都要绕路；Rust 桥接走 JSON IPC 不适合高频帧 |
| Tauri 桌面 + Flutter 移动 | 双栈人力翻倍，收益只在"复用 Web 资产"，而客户端 UI 本来就要重做 |
| 纯 Rust GUI（egui/Slint） | 达不到消费级视觉；控件与输入法生态不足 |
| 原生双端（Swift + Win32） | 三端三套代码，人力不允许 |
