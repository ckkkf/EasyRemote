# 六平台系统能力与可商用性评估（Phase 0）

> 文档归属：EasyRemote Phase 0 调研交付物。姊妹文档：docs/research/competitor-analysis.md。
> 调研时间：2026-11-28。所有"可用性"判断都区分两件事：**系统 API 是否真实存在** 与 **产品是否能合法/稳定地商用发布**。
> 本机实测环境（下称"本机"）见第 0.3 节，命令与输出均可在本仓库复现。

## 0. 判定口径

### 0.1 四档可用性定义（本文件所有表格都用这四档）

| 档位 | 定义 | 典型例子 |
|---|---|---|
| 可用 | API 在目标系统版本上存在、有官方文档、无需特殊签名或审核即可发布 | Windows DXGI Desktop Duplication；Linux X11 XShm |
| 受限 | API 存在，但需要用户授权 / 前台服务 / 额外驱动 / 系统签名 / 商店政策 / 特定会话类型才能工作 | Android MediaProjection（每次会话需用户同意）；macOS ScreenCaptureKit（需 TCC） |
| 需系统授权 | 能力本身可用，但**首次使用必须由用户在系统设置里授予权限**，未授权时表现为黑屏/无法注入 | macOS 屏幕录制、辅助功能；Android 屏幕录制对话框 |
| 不可用 | 无公开 API，或只有系统签名权限/私有 API 才能做到 | Android 普通应用注入输入事件；Web 页面注入本机输入 |

> 关键区别（任务要求必须分开）：**"需系统授权" ≠ "不可用"**。前者可以做成合法产品（引导用户授权），后者不能。反过来，**"API 存在" ≠ "可商用"**——例如 Android AccessibilityService 注入输入技术上可行，但 Google Play 政策将其限定为无障碍用途 [D05]。

### 0.2 证据等级

| 等级 | 含义 |
|---|---|
| 官方文档 | 厂商官方 API 文档 / 规范（Microsoft Learn、Apple Developer、Android Developers、freedesktop、W3C/MDN、kernel.org） |
| 官方 SDK 头文件实测 | 在本机 SDK 中用编译器/头文件验证符号、可用性宏、弃用状态（最硬的证据） |
| 源码 | AOSP 等公开源码中的权限声明 |
| 待确认 | 只有二手资料或推断，未取到一手证据 |

### 0.3 本机实测环境（用于"可验证性"判断）

实测命令与输出（2026-11-28，在本仓库根目录执行）：

| 项 | 值 | 命令 |
|---|---|---|
| 操作系统 | macOS 26.6.2（Build 25G83） | sw_vers |
| 架构 / SoC | arm64 / Apple M4 | uname -m ; sysctl machdep.cpu.brand_string |
| 开发者工具 | **仅 Command Line Tools**（/Library/Developer/CommandLineTools），**未安装完整 Xcode** | xcode-select -p ; xcodebuild -version |
| macOS SDK | MacOSX.sdk 26.5 | xcrun --show-sdk-version |
| clang | Apple clang 21.0.0 (clang-2100.1.1.101) | clang --version |
| Node / Python | v24.15.0 / 3.13.13 | node -v ; python3 -V |
| 其他工具 | ffmpeg、cargo、go、cmake 均可用；**无 adb** | command -v |
| 磁盘剩余 | 约 2.3 GiB | df -h / |

**结论（对本文件所有"我们能否验证"列的影响）**：
- 可做：macOS 侧 API 存在性/弃用状态的**编译探针**；任何纯协议/算法层的单测；Web 侧可跑 Playwright（node 已装）。
- 不可做：本机**无法构建 iOS 应用**（缺完整 Xcode 与 iOS SDK）；**无法跑 Android 真机/模拟器验证**（无 adb）；磁盘仅 2.3 GiB，不适合在本机拉大仓编译（这也是本次调研用 curl/git clone --depth 1 而非完整构建的原因）。

### 0.4 已完成的两个编译探针（macOS，硬证据）

探针 1：ScreenCaptureKit 是否可用（本机 SDK）

    #import <ScreenCaptureKit/ScreenCaptureKit.h>
    int main(void){ SCShareableContent *c = nil; SCStreamConfiguration *cfg = [SCStreamConfiguration new]; return 0; }

    clang -fobjc-arc -framework ScreenCaptureKit -framework Foundation -o t1 t1.m
    # 结果：编译通过（BUILD_OK），产物 33 KB

探针 2：CGDisplayStream 是否还能用（本机 SDK）

    CGDisplayStreamRef s = CGDisplayStreamCreate(CGMainDisplayID(), 640, 480, 'BGRA', NULL, NULL);

    # 结果：编译失败
    # t2.m:5:26: error: 'CGDisplayStreamCreate' is unavailable: obsoleted in macOS 15.0
    #            - Please use ScreenCaptureKit instead.

> 这条错误信息直接来自本机 SDK 26.5 的头文件标注（CGDisplayStream.h 中 SCREEN_CAPTURE_OBSOLETE(10.8,14.0,15.0)，即 10.8 引入、14.0 弃用、15.0 起不可用）。**结论：CGDisplayStream 不是"建议别用"，而是在 macOS 15+ 上编译期就不可用；任何以它为主路径的 macOS 采集方案在 2026 年都不可行。** [E01][E02][M04]

## 1. 总览：六平台 × 关键能力

图例：可用 / 受限 / 需授权 / 不可用

| 能力 | Windows | macOS | Linux | Android | iOS | Web |
|---|---|---|---|---|---|---|
| 屏幕采集（被控端） | 可用（DXGI 复制 / WinRT 采集） | 需授权（ScreenCaptureKit + TCC） | 可用（X11 XShm）/ 受限（Wayland portal） | 受限（MediaProjection，每次同意） | 受限（仅 ReplayKit 广播扩展，且 iOS 27 起弃用） | 不可用（浏览器不能采集**别的**设备屏幕） |
| 系统音频采集 | 可用（Media Foundation / WASAPI 环回） | 可用（ScreenCaptureKit 13+） | 受限（PipeWire monitor / PulseAudio monitor） | 受限（AudioPlaybackCapture 受应用允许限制）→ 待确认 | 不可用（广播扩展只拿 App 音频+麦克风）→ 待确认 | 不可用 |
| 硬件编码 | 可用（NVENC/QSV/AMF/MF） | 可用（VideoToolbox） | 可用（VAAPI/NVENC，依赖驱动） | 可用（MediaCodec 厂商实现） | 不适用（iOS 不做被控） | 不可用 |
| 硬件解码 | 可用（D3D11VA/DXVA/MF） | 可用（VideoToolbox） | 可用（VAAPI/NVDEC） | 可用（MediaCodec） | 可用（VideoToolbox） | 受限（WebCodecs/WebRTC，看 UA 与编码格式） |
| 输入注入（主控→被控） | 受限（SendInput 受 UIPI 限制） | 需授权（CGEvent + 辅助功能） | 可用（uinput，需 root/udev）/ 受限（Wayland libei 需 portal） | 不可用（INJECT_EVENTS 为 signature 权限） | 不适用 | 不可用 |
| 后台常驻 | 可用（服务/托盘，注意 Session 0） | 受限（菜单栏 App，无"服务"概念） | 可用（systemd user service） | 受限（前台服务类型限制） | 不可用（App 进后台即挂起） | 不适用 |
| 开机自启 | 可用（Run 键/计划任务） | 可用（SMAppService，13+） | 可用（systemd user + linger） | 受限（BOOT_COMPLETED 不能拉起 mediaProjection 前台服务）→ 待确认 | 不可用 | 不适用 |
| 分发限制 | 低（可自由分发，建议签名） | 高（签名 + 公证 + Gatekeeper） | 中（Flatpak/Snap 沙箱） | 高（Play 政策：无障碍/前台服务） | 极高（App Review 2.5.x + 后台限制） | 低（但必须 HTTPS） |

> 这张表是后面每一节结论的浓缩版；每一格的证据在该平台小节给出。

## 2. Windows

### 2.1 能力表

| 能力 | 可用性 | 关键限制（必须写进产品文档的） | 证据 | 我们能否验证 |
|---|---|---|---|---|
| 屏幕采集：DXGI Desktop Duplication | 可用 | Windows 8 起提供，替代 XDDM 镜像驱动；输出为 DXGI surface，可直接进 GPU 管线 | [P01] | CI（windows-latest）可编译；**采集需交互式会话 + 真实显示输出**，CI 无法跑通 |
| 同上：错误与并发限制 | 受限（工程约束） | DuplicateOutput 会返回 DXGI_ERROR_UNSUPPORTED（模式切换/桌面切换期间）、DXGI_ERROR_NOT_CURRENTLY_AVAILABLE（**系统默认最多 4 个并发复制应用**）、DXGI_ERROR_SESSION_DISCONNECTED（会话断开）；**同一进程对同一输出只能有一个复制接口** | [P02] | 需真机 + 多显示器 + RDP 场景手工验证 |
| 屏幕采集：Windows.Graphics.Capture（WinRT） | 可用 | 需要用户通过系统选择器授权（GraphicsCapturePicker，**Windows 10 1803 / 10.0.17134 起**）；适合"让用户选窗口/显示器"的交互 | [P03][P04] | 需真机（选择器为系统 UI） |
| 音频采集 | 可用 | 走 WASAPI 环回 / Media Foundation；需处理"无声卡设备"场景（同 UU 的痛点） | [P05] | 需真机 |
| 编码：Media Foundation | 可用 | Vista 起提供；硬编通过 Hardware MFT 暴露 | [P05][P06] | 需真机（编码器枚举） |
| 编码：NVENC | 可用 | H.264 / HEVC / AV1 硬件编码；SDK 覆盖 Windows 与 Linux | [P07] | 需 NVIDIA 真机 |
| 编码：AMD AMF | 可用 | AMF v1.5.3；Windows 10/11（另支持 Linux 部分发行版）；需较新 Adrenalin 驱动 | [P08] | 需 AMD 真机 |
| 编码：Intel QSV | 待确认 | 本次未取到 Intel oneVPL/QSV 的一手文档页（未抓取成功），**标待确认**，不写进 V1.0 承诺 | 待确认 | 需 Intel 真机 |
| 输入注入：SendInput | 受限 | **受 UIPI 约束**：只能向完整性级别 ≤ 自身的进程注入；被 UIPI 拦截时函数"失败但不报错"，返回值也不指示原因 | [P09] | 可单测参数打包；注入效果需真机（尤其提权窗口） |
| 以服务方式常驻 | 受限 | Windows Vista 起**服务不能直接与用户交互**；要进入用户会话必须用 WTSQueryUserToken + CreateProcessAsUser 之类间接方式 | [P10][P11] | 可编译；行为需真机 |
| 托盘/UI | 可用 | 纯应用层能力，无系统限制 | — | 可用 UI 自动化测试 |
| 开机自启 | 可用 | HKCU/HKLM 的 Run / RunOnce 注册表键；企业场景更适合计划任务 | [P12] | 需真机（注册表 + 重启） |

### 2.2 结论（Windows）

- **可承诺**：屏幕采集（DXGI + WinRT 双路径）、硬件编码（NVENC/AMF，QSV 待确认）、输入注入（同权限级别）、托盘常驻、开机自启、被控端 + 主控端双角色。
- **有条件承诺**：
  - "注入到以管理员运行的窗口" → 需要 EasyRemote 自身也以管理员运行，且要向用户解释 UAC；否则只能注入同级别进程（[P09]）。产品上必须给出明确错误提示，而不是静默失败。
  - "服务化后台运行 + 用户会话采集" → 必须拆成"服务（负责自启/守护）+ 用户态进程（负责采集/注入）"两段式，中间用 IPC；否则会遇到 Session 0 隔离（[P10]）。
- **明确不支持**：在 UAC 安全桌面（Secure Desktop）、锁屏界面、以及受保护内容（DRM）上采集/注入。**这一条本次没有取到微软的一手文档原文 → 待确认**，但按 [P02] 的 SESSION_DISCONNECTED / UNSUPPORTED 语义，工程上必须按"可能随时失败并自动恢复"来设计。

## 3. macOS

### 3.1 能力表

| 能力 | 可用性 | 关键限制 | 证据 | 我们能否验证 |
|---|---|---|---|---|
| 屏幕采集：ScreenCaptureKit | 需系统授权 | macOS **12.3+**；SCShareableContent 仅 macOS（iOS 侧是 27.0 才引入的另一个形态）；需"屏幕与系统音频录制"TCC 授权 | [M01][M02][M03][M09] | **本机可编译验证（已通过）**；实际采集需人工授权，CI 不可 |
| 屏幕采集：CGDisplayStream | **不可用** | 10.8 引入、14.0 弃用、**15.0 起 obsoleted**；本机 SDK 编译直接报错并提示改用 ScreenCaptureKit | [M04][E02] | **本机已实测（编译失败）** |
| 音频采集：ScreenCaptureKit 音轨 | 需系统授权 | 音频捕获 API 自 **macOS 13.0** 起提供（capturesAudio / excludesCurrentProcessAudio） | [M02] | 需人工授权后实测 |
| 编码：VideoToolbox | 可用 | VTCompressionSessionCreate；硬编是否可用取决于机型，需要用会话创建结果判断 | [M05][M06][E03] | 本机可用头文件验证符号；实际编码需运行 |
| 解码：VideoToolbox | 可用 | VTDecompressionSession | [M06] | 同上 |
| 输入注入：CGEvent | 需系统授权 | CGEventPost 存在（CGEvent.h），但进程必须在"辅助功能"白名单内，否则事件被丢弃且不报错；可用 AXIsProcessTrustedWithOptions + kAXTrustedCheckOptionPrompt 主动申请 | [M10][M11][E03] | 本机可编译；注入效果需人工授权 |
| 输入监听（把系统快捷键转给被控端） | 需系统授权 | 需"输入监控"权限（同类产品 UU 远程的官方帮助明确要求） | [M12] | 需人工授权 |
| 登录项/开机自启 | 可用 | SMAppService（macOS **13.0+**）：mainAppService / loginItemServiceWithIdentifier / registerAndReturnError | [M07][E03] | 本机可编译；注册行为需签名后真机 |
| 分发：签名 + 公证 | 必需 | 未公证的 App 在 Gatekeeper 下会被拦截；公证是 Apple 官方流程 | [M08] | 需开发者账号 |
| 后台常驻 | 受限 | macOS 没有"服务"概念，只能菜单栏 App + LaunchAgent；被系统休眠/App Nap 影响 | 待确认（未取到 App Nap 一手文档） | 需真机长时间运行 |

### 3.2 结论（macOS）

- **可承诺**：ScreenCaptureKit 采集（画面 + 系统音频）、VideoToolbox 编解码、CGEvent 注入（授权后）、SMAppService 登录项、签名 + 公证分发、被控端 + 主控端双角色。
- **有条件承诺**：
  - 首次使用的授权引导是**产品能力的一部分**：屏幕录制 + 辅助功能（+ 输入监控）三项授权，缺一项就有明确的功能缺失（黑屏 / 不能控 / 快捷键失效）。竞品 UU 的官方帮助也把"授权后必须重启客户端"写成必读条目 [M12]，EasyRemote 必须做同样的引导与自检。
  - 虚拟屏/多屏：macOS 无 Windows 那种虚拟显示驱动生态，**V1.0 只承诺"枚举并切换已有显示器"**，虚拟屏列为后续。
- **明确不支持**：以 CGDisplayStream 为采集后端（编译期即失败）；在未授权辅助功能的情况下注入输入。

## 4. Linux

### 4.1 能力表

| 能力 | 可用性 | 关键限制 | 证据 | 我们能否验证 |
|---|---|---|---|---|
| 屏幕采集：X11 MIT-SHM | 可用 | XShmCreateImage + XShmGetImage 把图像读到共享内存段，需先 XShmAttach；只在 X11 会话有效 | [L01] | **可 CI 验证**：ubuntu-latest + Xvfb 可跑通采集循环（本机是 macOS，需容器） |
| 屏幕采集：Wayland（xdg-desktop-portal ScreenCast） | 需系统授权 | 通过 portal 创建 screen cast 会话，底层是 **PipeWire** 流；接口版本文档为 **version 6**；用户必须在门户对话框里选择屏幕/窗口 | [L02][L09] | 需真实 Wayland 会话（GNOME/KDE），CI 难自动化 |
| 输入注入：uinput | 受限（需权限） | 写 /dev/uinput（或 /dev/input/uinput）创建虚拟输入设备并发送事件；需要 root 或 udev 规则授权 | [L05] | 可 CI 验证内核接口存在性（需 privileged 容器），行为需真机 |
| 输入注入：Wayland（RemoteDesktop portal + libei/EIS） | 需系统授权 | portal 提供两条路：**ConnectToEIS()（推荐，走 libei/EI 协议）** 或 D-Bus 的 Notify* 方法（NotifyPointerMotion / NotifyKeyboardKeycode 等）；一旦建立 EIS 连接就不能再用 Notify*；支持 persist_mode / restore_token 做会话持久化 | [L03][L04] | 需真实 Wayland 会话 + 用户授权 |
| 编码：VAAPI | 可用 | libva 提供的硬件编解码接口，需驱动 + 硬件支持 | [L08] | 需 Intel/AMD 真机 |
| 编码：NVENC | 可用 | NVIDIA Video Codec SDK 覆盖 Linux | [P07] | 需 NVIDIA 真机 |
| 音频采集 | 待确认 | 常规做法是抓 PipeWire/PulseAudio 的 monitor 源，但本次未取到一手文档说明其权限模型 | 待确认 | 需真机 |
| 后台常驻 / 开机自启 | 可用（推断） | systemd 用户级 service（systemctl --user）+ linger；本次只确认 systemd.service 手册页存在，**未取到 user service/linger 的一手条款 → 待确认** | [L07] / 待确认 | CI 可解析 unit 文件语法 |
| Flatpak 分发 | 受限 | 默认沙箱：**不能访问任何设备节点（除极少数）、不能访问宿主 X11 / 系统 D-Bus / PulseAudio**，需要显式 --device=dri、--socket=x11/wayland/pulseaudio、--filesystem 授权 | [L06] | 可 CI 构建 flatpak；运行需真机 |
| 多显示器 | 可用（X11）/ 受限（Wayland） | X11 可用 XRandR 枚举；Wayland 下由 portal 返回的 stream 决定 | 待确认（未抓 XRandR 文档） | 需真机 |

### 4.2 结论（Linux）

- **可承诺（V1.0）**：X11 会话下的采集（XShm）+ uinput 注入 + VAAPI/NVENC 编码 + systemd user 自启；被控端与主控端双角色。
- **有条件承诺（V1.0 可交付但必须写清授权流程）**：Wayland 下通过 portal 采集 + libei 注入。这不是"技术难题"，而是"必须走门户授权"的产品流程：用户每次（或按 persist_mode 持久化后）要在系统对话框里选择共享内容。
- **明确不支持**：Flatpak 沙箱内"开箱即用"的完整被控能力（需额外 socket/device 权限，且 Wayland 注入仍受门户约束）；X11 之外的全局热键/全局输入监听在 Wayland 下不可用（推断，**待确认**）。

## 5. Android

### 5.1 能力表

| 能力 | 可用性 | 关键限制 | 证据 | 我们能否验证 |
|---|---|---|---|---|
| 屏幕采集：MediaProjection | 需系统授权 | API 21+；**每次会话都必须先获得用户同意**；返回的 MediaProjection token **只能用于一次 createVirtualDisplay()**；Android 14+ 重复使用或未按规范启动会抛 SecurityException | [D01] | 本机无 adb，**不可本机验证**；CI 只能跑单元测试 |
| 单应用共享（Android 14+） | 可用 | Android 14 起支持"只共享一个应用窗口"，且会排除状态栏/导航栏/通知等系统 UI | [D01] | 需 Android 14 真机 |
| 前台服务类型：mediaProjection | 受限 | manifest 必须声明 FOREGROUND_SERVICE_MEDIA_PROJECTION 且 service 的 android:foregroundServiceType 为 mediaProjection；**运行时前置条件：必须先调用 createScreenCaptureIntent() 并得到用户授权，才能启动该前台服务** | [D02] | 需真机（权限流） |
| 编码/解码：MediaCodec | 可用 | 通过 MediaCodecList.findEncoderForFormat/findDecoderForFormat 选码；createByCodecName 在 codec 不存在时抛 IOException；硬编由厂商实现，能力差异大 | [D03] | 需真机（编码器枚举因机型而异） |
| 输入注入（普通应用） | **不可用** | AOSP 中 android.permission.INJECT_EVENTS 的 protectionLevel 是 **signature**（只有系统签名应用可持有）；同类高危权限 READ_FRAME_BUFFER 为 signature 加 recents、CAPTURE_VIDEO_OUTPUT 为 signature | [D04] | **源码可查（已读 AOSP AndroidManifest.xml）** |
| 输入注入（AccessibilityService 路径） | 受限（政策） | Google Play **限制 AccessibilityService API 的用途**：只有"帮助残障用户访问设备"的服务才能声明 isAccessibilityTool；用于自动化的必须在 Play 完成 Permission Declaration Form 并获批；声明 isAccessibilityTool 可豁免"显著披露与同意"要求 | [D05] | 政策可读；上架结果只能由 Play 审核决定 |
| 后台运行 | 受限 | 依赖前台服务；Android 15+ 对 mediaProjection 前台服务的启动场景有额外限制（文档原文被截断，**待确认具体条款**） | [D02] | 需真机 |
| 开机自启 | 受限 | BOOT_COMPLETED 不能用于拉起 mediaProjection 前台服务（前置条件要求先有用户同意）→ 推断，**待确认** | [D02] | 需真机 |
| 音频采集（内录） | 待确认 | 需要 AudioPlaybackCapture，且被捕获应用必须允许被捕获；本次未取一手文档 | 待确认 | 需真机 |
| 分发 | 高约束 | Play 政策（无障碍 API、前台服务）；国内还需各厂商商店合规 | [D05] | — |

### 5.2 结论（Android）

- **可承诺（V1.0）**：Android 作为**主控端**（解码 + 触摸输入 + 手柄）——这部分没有政策风险。
- **有条件承诺**：Android 作为**被控端**（MediaProjection 共享屏幕）。必须实现：每次会话的同意对话框、前台服务类型声明与通知、用户拒绝/中断的恢复路径、以及"共享单应用 vs 整屏"的选择。**Android 被控在 V1.0 建议只做"用户主动发起的一次性共享"，不做常驻静默采集。**
- **明确不支持**：用 INJECT_EVENTS 做系统级输入注入（普通应用拿不到 signature 权限）；用无障碍服务做通用远控输入注入（Play 政策不允许，属于"自动化"用途且需申报）。因此 **Android 作为被控端时，V1.0 只承诺"看画面"，不承诺"可控"**；若必须可控，只能引导用户开启无障碍并明确告知用途，且国内分发与 Play 分发要分别评估。

## 6. iOS

### 6.1 能力表

| 能力 | 可用性 | 关键限制 | 证据 | 我们能否验证 |
|---|---|---|---|---|
| 作为主控端：解码 | 可用 | VideoToolbox（VTDecompressionSession，iOS 6+） | [I04] | 需 Xcode + 真机（**本机无 Xcode，不可验证**） |
| 作为主控端：外部键盘 | 可用 | GCKeyboard（iOS 14+）；也可用 UIKeyCommand | [I05] | 需真机 |
| 作为主控端：指针/鼠标 | 受限 | UIPointerInteraction（iOS/iPadOS 13.4+）是**本机指针样式/悬停效果**的 API，不是"把鼠标事件发给远端"的能力；把 iPad 指针映射成远端鼠标需自行实现坐标变换 | [I06] | 需真机 |
| 屏幕广播（被控/直播） | 受限 + 即将弃用 | ReplayKit 广播上传扩展：RPBroadcastSampleHandler 自 **iOS 10** 引入，**iOS 27.0 起弃用**，官方替代是 ScreenCaptureKit 的 SCContentSharingPicker；RPSystemBroadcastPickerView 同样 deprecated 27.0 | [I01][I02] | 需 Xcode + 真机 |
| 新路径：ScreenCaptureKit / SCContentSharingPicker | 待确认（新） | ScreenCaptureKit 文档标注 **iOS 27.0** 起引入；SCContentSharingPicker iOS 27.0 / macOS 14.0；实际可用性与审核态度**待确认** | [I03] | 需 Xcode 27 + 真机 |
| 后台运行 | **不可用** | App 进入后台会走 background execution sequence 并被挂起；没有"常驻采集"的合法路径 | [I07] | 文档可读；行为需真机 |
| 开机自启 | **不可用** | 无此机制 | [I07] | — |
| 分发/审核 | 极高约束 | App Review 2.5.1（仅公开 API、必须在当前发行版系统上运行、需淘汰弃用 API）；2.5.2（自包含、不得下载执行改变功能的代码）；2.5.4（多任务 App 的后台服务只能用于其预期用途） | [I08] | 只能由审核结果验证 |
| 音频（被控端系统声音） | **不可用** | 无系统级"把整机声音送给远端"的公开路径（被控端本身也不成立） | 待确认（未取到一手否定证据） | — |

### 6.2 结论（iOS）

- **可承诺（V1.0）**：iOS 作为**纯主控端**——解码（VideoToolbox）、渲染、触摸/手势输入、外部键盘（GCKeyboard）、设备管理与连接入口。这与产品基线"iOS 重点支持远程控制客户端"完全一致。
- **有条件承诺**：iOS 上的"屏幕广播"只能通过系统广播/共享选择器由**用户主动发起**，且扩展生命周期由系统控制（ReplayKit 广播扩展在 iOS 27 起被弃用，需迁移到 ScreenCaptureKit 的共享选择器）。**V1.0 不建议把 iOS 屏幕广播列入承诺**，列入"实验性"更合适。
- **明确不支持**：iOS 作为被控端被远程控制；iOS 后台常驻；任何绕过系统共享选择器的采集方式（同时违反 2.5.1/2.5.2）。

## 7. Web

### 7.1 能力表

| 能力 | 可用性 | 关键限制 | 证据 | 我们能否验证 |
|---|---|---|---|---|
| 视频解码：WebCodecs | 受限 | 提供 VideoDecoder/VideoEncoder，逐帧控制，**可利用硬件加速**；但编码格式支持差异大：**HEVC 在 Apple 平台之外支持缺口明显**，AV1 硬编仍有限 | [W01] | **可本机验证**：node + Playwright/Chromium 可跑能力探测页 |
| 视频接收：WebRTC | 可用 | W3C 标准，浏览器内置 jitter buffer/拥塞控制；但**无法精确控制解码参数**，延迟下限受浏览器实现影响 | [W06] | 可本机验证（两个 Chromium 实例互通） |
| 传输：WebTransport | 可用（需 HTTPS） | 基于 HTTP/3(QUIC)，支持多流、单向流、乱序交付与**类 UDP 的 datagram**；**secure context（HTTPS）必需** | [W03] | 可本机验证（需本地证书 + 支持 WebTransport 的 Chromium） |
| 传输：WebSocket | 可用（需 HTTPS/WSS） | 基于 TCP，队头阻塞；适合信令/控制面，不适合高码率视频 | [W04] | 可本机验证 |
| 本地屏幕采集：getDisplayMedia | 受限 | **secure context 必需**；**必须由用户手势触发（transient activation）**；授权**不能被持久化**，每次都要询问 | [W02] | 可本机验证（Playwright 可授予假流） |
| 输入注入到本机 | **不可用** | 浏览器沙箱内没有向操作系统注入输入的 API | — | — |
| 剪贴板 | 受限 | Clipboard API 需权限/用户手势，且不同浏览器策略不同 | [W05] | 可本机验证（Chromium） |
| 音频播放 | 可用 | 需用户手势解锁 AudioContext（浏览器自动播放策略）→ 待确认（未取一手文档） | 待确认 | 可本机验证 |

### 7.2 结论（Web）

- **可承诺（V1.0）**：Web 端做**设备管理 + 连接入口 + 只读观看（可选）**：登录、设备列表、发起连接、查看会话状态。这与产品基线"不得把浏览器包装成具备原生权限的完整客户端"一致。
- **有条件承诺**：Web 端"观看远端画面"——用 WebRTC 接收（兼容性最好）或 WebTransport + WebCodecs（延迟更低但依赖浏览器实现），必须 HTTPS，且要接受"浏览器解码能力不可控"。
- **明确不支持**：Web 端注入键鼠到本机、Web 端作为被控端、以及任何非 HTTPS 场景。

## 8. 可验证性工程化（本机 / CI 到什么程度）

| 平台 | 本机（当前 macOS 环境） | CI（GitHub Actions 等） | 必须真机/人工的部分 |
|---|---|---|---|
| Windows | 不可（非 Windows） | **可**：windows-latest 编译、单测、编码器枚举（无 GPU 时走软编） | DXGI 采集、SendInput 注入、Session 0 行为、UAC 提权窗口 |
| macOS | **可**：编译探针（已跑通 2 个）、单元测试、VideoToolbox 会话创建 | macOS runner：编译 + 单测；**采集/注入需人工授权**，CI 只能 mock | 屏幕录制/辅助功能授权流程、公证、SMAppService 实际注册 |
| Linux | 不可（需容器/远端） | **可**：ubuntu-latest + Xvfb 跑 X11 采集与 uinput（需 privileged）；flatpak 构建 | Wayland portal 流程、VAAPI/NVENC 实编、多显示器 |
| Android | 不可（无 adb、无模拟器） | 可：Gradle 单测、lint、APK 构建 | MediaProjection 同意流程、前台服务通知、各厂商 ROM 差异、Play 审核 |
| iOS | 不可（**无完整 Xcode**） | macOS runner + Xcode：编译 + 单测 + 模拟器 UI 测试 | ReplayKit/SCContentSharingPicker 真机行为、App Review |
| Web | **可**：node 24 + Playwright/Chromium | 可：Playwright 全流程 | Safari/Firefox 差异、真实网络下的 WebTransport |

**建议的最小验证闭环（可直接落地）**：
1. macOS：把第 0.4 节两个编译探针做成 CI 里的"API 存在性测试"（一项必须编译成功，一项必须编译失败），防止有人把 CGDisplayStream 重新引入。
2. 编码器：写一个 probe-encoders 二进制，在 Win/macOS/Linux 上输出可用编码器清单（NVENC/QSV/AMF/VideoToolbox/VAAPI/x264），作为 CI artifact 与用户端"能力上报"的同一份代码。
3. 采集：Linux 用 Xvfb 跑真实采集循环并断言帧数 > 0；Windows/macOS 用"录制测试图 → 校验像素"的半自动脚本，人工授权后一键执行。
4. 网络：P2P/中继的判定逻辑用可注入的假网络栈做单测（不依赖真实 NAT），真实打洞成功率另做长跑统计。

## 9. 分发与合规限制摘要

| 平台 | 硬性要求 | 依据 |
|---|---|---|
| Windows | 代码签名（降低 SmartScreen 警告，非强制）；服务/驱动的安装与卸载必须可逆 | 工程实践；驱动见各平台文档（待确认） |
| macOS | Developer ID 签名 + **公证（notarization）**，否则 Gatekeeper 拦截；登录项用 SMAppService | [M08][M07] |
| Linux | 自由分发；Flatpak 需声明 socket/device 权限，权限越多越难被用户信任 | [L06] |
| Android | Play：AccessibilityService 用途限制 + 声明表；前台服务类型必须匹配用途 | [D05][D02] |
| iOS | App Review 2.5.1/2.5.2/2.5.4；后台挂起；仅公开 API | [I08][I07] |
| Web | 必须 HTTPS（secure context）；getDisplayMedia 必须用户手势且不可持久授权 | [W02][W03] |

## 10. EasyRemote V1.0 承诺结论（可承诺 / 有条件承诺 / 明确不支持）

> 依据：仓库 提示词.md 第 2.1 节（平台角色）、第 2.2 节（12 项必做）、第 7 节（安全）与第 9 节（UI 不得显示假数据）。

### 10.1 按平台

| 平台 | 可承诺 | 有条件承诺 | 明确不支持 |
|---|---|---|---|
| **Windows** | 被控端（DXGI 采集 + NVENC/AMF/软编 + 音频）、主控端、键鼠注入（同权限级）、文件传输、剪贴板、托盘、开机自启 | 提权窗口注入（需同权限运行）、服务化常驻（须拆服务+用户态进程）、QSV 编码（待确认） | 安全桌面/锁屏采集注入、DRM 受保护内容 |
| **macOS** | 被控端（ScreenCaptureKit + VideoToolbox + 系统音频）、主控端、键鼠注入（授权后）、登录项、公证分发、文件传输、剪贴板 | 首次授权引导（屏幕录制/辅助功能/输入监控三项）、多显示器切换 | CGDisplayStream 方案、未授权下的注入、虚拟显示驱动式虚拟屏 |
| **Linux** | 被控端（X11 XShm + VAAPI/NVENC）、主控端、uinput 注入、systemd user 自启 | Wayland：portal ScreenCast 采集 + libei 注入（必须门户授权）；Flatpak 需额外权限声明 | Flatpak 内免配置的完整被控、Wayland 全局热键 |
| **Android** | 主控端（解码 + 触摸 + 手柄 + 文件接收） | 被控端：仅"用户主动发起的一次性屏幕共享"（MediaProjection + mediaProjection 前台服务），**只保证看画面** | 系统级输入注入（INJECT_EVENTS 为 signature）、用无障碍做通用远控注入、常驻静默采集 |
| **iOS** | 主控端（VideoToolbox 解码 + 触摸/手势 + GCKeyboard + 设备管理） | 屏幕广播（ReplayKit → 迁移 ScreenCaptureKit 选择器），列为实验性 | 作为被控端、后台常驻、任何非系统选择器的采集 |
| **Web** | 设备管理、连接入口、会话状态、只读观看（WebRTC 优先） | WebCodecs + WebTransport 低延迟观看（依赖浏览器，需 HTTPS） | 作为被控端、注入本机输入、非 HTTPS 场景 |

### 10.2 按 V1.0 的 12 项必做功能（跨平台可行性一览）

| 必做项 | Windows | macOS | Linux | Android | iOS | Web |
|---|---|---|---|---|---|---|
| 账号/登录 | 可承诺 | 可承诺 | 可承诺 | 可承诺 | 可承诺 | 可承诺 |
| 设备注册/绑定 | 可承诺 | 可承诺 | 可承诺 | 可承诺 | 可承诺 | 可承诺 |
| 在线状态/发现 | 可承诺 | 可承诺 | 可承诺 | 可承诺 | 可承诺 | 可承诺 |
| 远程连接/断开 | 可承诺 | 可承诺 | 可承诺 | 可承诺（主控） | 可承诺（主控） | 有条件（观看） |
| 远程桌面/画面 | 可承诺 | 可承诺 | 可承诺（X11）/ 有条件（Wayland） | 可承诺（主控） | 可承诺（主控） | 有条件 |
| 键鼠/触摸控制 | 可承诺 | 可承诺 | 可承诺（X11）/ 有条件（Wayland） | 仅触摸（主控） | 仅触摸（主控） | 不支持 |
| 音频传输 | 可承诺 | 可承诺（13+） | 待确认 | 主控播放可承诺 | 主控播放可承诺 | 有条件（手势解锁） |
| 画质/分辨率/帧率 | 可承诺 | 可承诺 | 可承诺 | 可承诺 | 可承诺 | 有条件 |
| 文件传输 | 可承诺 | 可承诺 | 可承诺 | 可承诺 | 可承诺 | 有条件（浏览器下载） |
| 剪贴板同步 | 可承诺 | 可承诺 | 可承诺 | 有条件（前台 + 权限） | 有条件 | 有条件（权限/手势） |
| 网络状态/诊断 | 可承诺 | 可承诺 | 可承诺 | 可承诺 | 可承诺 | 可承诺 |
| 连接安全/权限 | 可承诺 | 可承诺 | 可承诺 | 可承诺 | 可承诺 | 可承诺 |

## 11. 待确认清单（必须拿到一手证据才能写进承诺）

1. **Windows Intel QSV**：未抓取到 Intel oneVPL/QSV 官方文档页（抓取失败），能力与授权条款待确认。
2. **Windows 安全桌面/锁屏采集与注入**：未取到微软一手文档原文，仅从错误码语义推断。
3. **macOS 虚拟显示**：是否存在可商用的公开 API（CGVirtualDisplay 之类）未验证；不同 macOS 版本可用性未验证。
4. **macOS App Nap / 后台节流**对长连接的影响：未取一手文档。
5. **Linux 音频采集权限模型**（PipeWire monitor 源是否需要额外授权）未取一手文档。
6. **Linux systemd user + linger 开机自启**的官方条款未取。
7. **Linux Wayland 全局热键**是否完全不可用：仅有推断。
8. **Android 15+ 对 mediaProjection 前台服务启动场景的具体限制**：文档原文被截断。
9. **Android 内录（AudioPlaybackCapture）**的允许条件未取一手文档。
10. **Android 开机自启 + 前台服务**的组合限制未取一手条款。
11. **iOS 音频（被控端系统声音）不可用**：未取到明确的一手否定证据。
12. **iOS 27 ScreenCaptureKit / SCContentSharingPicker 在远控类 App 上的审核态度**：新 API，无先例。
13. **Web 自动播放策略解锁条件**：未取一手文档。
14. **各平台 DRM/受保护内容**的采集边界：未系统整理。

## 12. 来源

### 12.1 本机实测（本文件独有）

- [E01] 本机 SDK 探针：ScreenCaptureKit 编译通过（命令与输出见第 0.4 节），SDK 路径 /Library/Developer/CommandLineTools/SDKs/MacOSX.sdk（26.5）
- [E02] 本机 SDK 探针：CGDisplayStreamCreate 编译失败，错误内容为 "obsoleted in macOS 15.0 - Please use ScreenCaptureKit instead"；头文件标注 CGDisplayStream.h: SCREEN_CAPTURE_OBSOLETE(10.8,14.0,15.0)
- [E03] 本机 SDK 头文件符号核验：CGEvent.h:353 CGEventPost / :372 CGEventPostToPid；AXUIElement.h:64 AXIsProcessTrustedWithOptions(CF_AVAILABLE_MAC(10_9))；SMAppService.h:81/91 loginItemServiceWithIdentifier / mainAppService（macOS 13.0+）；VTCompressionSession.h:142 VTCompressionSessionCreate

### 12.2 Windows

- [P01] Microsoft Learn, Desktop Duplication API — https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/desktop-dup-api
- [P02] Microsoft Learn, IDXGIOutput1::DuplicateOutput（错误码与并发上限）— https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_2/nf-dxgi1_2-idxgioutput1-duplicateoutput
- [P03] Microsoft Learn, Windows.Graphics.Capture Namespace — https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture
- [P04] Microsoft Learn, GraphicsCapturePicker（Windows 10 1803 / 10.0.17134）— https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturepicker
- [P05] Microsoft Learn, Microsoft Media Foundation（Vista+）— https://learn.microsoft.com/en-us/windows/win32/medfound/microsoft-media-foundation-sdk
- [P06] Microsoft Learn, Hardware MFTs — https://learn.microsoft.com/en-us/windows/win32/medfound/hardware-mfts
- [P07] NVIDIA, Video Codec SDK（NVENC/NVDEC，H.264/HEVC/AV1，Windows 与 Linux）— https://developer.nvidia.com/nvidia-video-codec-sdk
- [P08] GPUOpen, AMD Advanced Media Framework（AMF v1.5.3，Win10/11 + Linux）— https://gpuopen.com/advanced-media-framework/
- [P09] Microsoft Learn, SendInput（UIPI 约束与静默失败）— https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-sendinput
- [P10] Microsoft Learn, Interactive Services（Vista 起服务不能直接与用户交互）— https://learn.microsoft.com/en-us/windows/win32/services/interactive-services
- [P11] Microsoft Learn, Services（服务概述）— https://learn.microsoft.com/en-us/windows/win32/services/services
- [P12] Microsoft Learn, Run and RunOnce Registry Keys — https://learn.microsoft.com/en-us/windows/win32/setupapi/run-and-runonce-registry-keys

### 12.3 macOS

- [M01] Apple Developer, ScreenCaptureKit（macOS 12.3+）— https://developer.apple.com/documentation/screencapturekit
- [M02] Apple Developer, SCStreamConfiguration.capturesAudio / excludesCurrentProcessAudio（macOS 13.0+）— https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration/capturesaudio
- [M03] Apple Developer, SCShareableContent（仅 macOS 12.3+ / Mac Catalyst 18.2）— https://developer.apple.com/documentation/screencapturekit/scshareablecontent
- [M04] Apple Developer, CGDisplayStream（配合 [E02] 的本机编译结果）— https://developer.apple.com/documentation/coregraphics/cgdisplaystream
- [M05] Apple Developer, VTCompressionSession — https://developer.apple.com/documentation/videotoolbox/vtcompressionsession
- [M06] Apple Developer, VTDecompressionSession — https://developer.apple.com/documentation/videotoolbox/vtdecompressionsession
- [M07] Apple Developer, SMAppService（macOS 13.0+）— https://developer.apple.com/documentation/servicemanagement/smappservice
- [M08] Apple Developer, Notarizing macOS software before distribution — https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution
- [M09] Apple 支持文档：Control access to screen and system audio recording on Mac — https://support.apple.com/guide/mac-help/control-access-to-screen-and-system-audio-recording-on-mac-mchld6aa7d23/mac
- [M10] Apple 支持文档：Allow apps to control your computer（辅助功能）— https://support.apple.com/guide/mac-help/allow-apps-to-control-your-computer-mh32356/mac （本次抓取正文受限，路径依据同一 Privacy & Security 设置页与 [M12]）
- [M11] Apple Developer, AXIsProcessTrustedWithOptions / kAXTrustedCheckOptionPrompt（见 [E03] 头文件核验）— https://developer.apple.com/documentation/applicationservices/axisprocesstrustedwithoptions(_:)
- [M12] UU 远程帮助《功能快捷键设置教程》（macOS 控制端需"辅助功能"与"输入监控"权限，V4.34.0+）— https://uuyc.163.com/help/20260509/40220_1299543.html

### 12.4 Linux

- [L01] X.Org, MIT-SHM（XShmCreateImage / XShmGetImage / XShmAttach），X11R7.7 文档 — http://www.x.org/releases/X11R7.7/doc/xextproto/shm.html
- [L02] xdg-desktop-portal, ScreenCast（version 6，PipeWire）— https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.ScreenCast.html
- [L03] xdg-desktop-portal, RemoteDesktop（version 2；ConnectToEIS 推荐；Notify* 方法；persist_mode/restore_token）— https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.RemoteDesktop.html
- [L04] libei 文档（EI client / EIS implementation）— https://libinput.pages.freedesktop.org/libei/
- [L05] Linux Kernel 文档, uinput（/dev/uinput 创建虚拟输入设备并发送事件）— https://www.kernel.org/doc/html/latest/input/uinput.html
- [L06] Flatpak 文档, Sandbox Permissions — https://docs.flatpak.org/en/latest/sandbox-permissions.html
- [L07] systemd.service 手册 — https://www.freedesktop.org/software/systemd/man/latest/systemd.service.html
- [L08] libva（VA-API 硬件编解码接口）— https://github.com/intel/libva
- [L09] PipeWire 文档 — https://docs.pipewire.org/

### 12.5 Android

- [D01] Android Developers, Media projection（每次会话需用户同意、token 单次、Android 14 SecurityException、Android 14 单应用共享）— https://developer.android.com/media/grow/media-projection
- [D02] Android Developers, Foreground service types → Media projection — https://developer.android.com/develop/background-work/services/fgs/service-types
- [D03] Android Developers, MediaCodec 参考 — https://developer.android.com/reference/android/media/MediaCodec
- [D04] AOSP, frameworks/base/core/res/AndroidManifest.xml（INJECT_EVENTS protectionLevel=signature 等）— https://raw.githubusercontent.com/aosp-mirror/platform_frameworks_base/main/core/res/AndroidManifest.xml
- [D05] Google Play Console Help, Use of the AccessibilityService API — https://support.google.com/googleplay/android-developer/answer/10964491

### 12.6 iOS

- [I01] Apple Developer, RPBroadcastSampleHandler（iOS 10.0 引入，deprecated 27.0）— https://developer.apple.com/documentation/replaykit/rpbroadcastsamplehandler
- [I02] Apple Developer, RPSystemBroadcastPickerView（deprecated 27.0，替代为 ScreenCaptureKit SCContentSharingPicker）— https://developer.apple.com/documentation/replaykit/rpsystembroadcastpickerview
- [I03] Apple Developer, SCContentSharingPicker（iOS 27.0 / macOS 14.0）— https://developer.apple.com/documentation/screencapturekit/sccontentsharingpicker
- [I04] Apple Developer, VTDecompressionSession（iOS 6.0+）— https://developer.apple.com/documentation/videotoolbox/vtdecompressionsession
- [I05] Apple Developer, GCKeyboard（iOS 14.0+）— https://developer.apple.com/documentation/gamecontroller/gckeyboard
- [I06] Apple Developer, UIPointerInteraction（iOS/iPadOS 13.4+）— https://developer.apple.com/documentation/uikit/uipointerinteraction
- [I07] Apple Developer, About the background execution sequence — https://developer.apple.com/documentation/uikit/about-the-background-execution-sequence
- [I08] Apple, App Store Review Guidelines（2.5.1 / 2.5.2 / 2.5.4）— https://developer.apple.com/app-store/review/guidelines/

### 12.7 Web

- [W01] MDN, WebCodecs API — https://developer.mozilla.org/en-US/docs/Web/API/WebCodecs_API
- [W02] MDN, MediaDevices.getDisplayMedia（secure context、transient activation、授权不可持久化）— https://developer.mozilla.org/en-US/docs/Web/API/MediaDevices/getDisplayMedia
- [W03] MDN, WebTransport API（secure context、HTTP/3、datagram/多流）— https://developer.mozilla.org/en-US/docs/Web/API/WebTransport_API
- [W04] MDN, WebSockets API — https://developer.mozilla.org/en-US/docs/Web/API/WebSockets_API
- [W05] MDN, Clipboard API — https://developer.mozilla.org/en-US/docs/Web/API/Clipboard_API
- [W06] W3C, WebRTC: Real-Time Communication in Browsers — https://www.w3.org/TR/webrtc/

---

### 附：本文件的自我约束

- 每一行的"可用性"都由"系统 API 是否存在 + 是否有合法发布路径"两个维度判定；凡是只有 API 文档、没有分发路径结论的，都在该行写了限制。
- 标"待确认"的一律没有进入 V1.0 承诺表（第 10 节）。
- 本文件不含任何对第三方闭源产品的逆向结论；macOS 侧结论以本机 SDK 编译结果为准，可复现。


