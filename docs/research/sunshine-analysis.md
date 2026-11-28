# Sunshine 主机端深度分析（EasyRemote 技术调研）

> 对象：LizardByte/Sunshine（C++23，GPL-3.0-only），GameStream 协议主机端实现
> 分析快照：commit `738edb646494753fed1a4e4155389ae8e6e11fba`（2026-11-28，`git log -1` 取得）
> 最近一次 GitHub Release：`v2026.914.233613`（GitHub API `releases/latest` 取得，见来源）
> 读者：EasyRemote 主机端架构/产品决策
> 标记约定：凡未能从源码或官方文档直接验证的结论，标注 **待确认** 并给出尝试验证的来源。

---

## 0. 快速结论（给决策者，先看这一页）

1. **Sunshine 不是一个可以直接“拿来当产品内核”的库**：它是一个完整的单进程应用（`sunshine`），把采集、编码、RTSP/GameStream 服务、输入注入、Web UI、UPnP、托盘都编译进同一个可执行文件（`src/main.cpp` 里的 `main()` 串起全部子系统）。没有稳定的 C/C++ 公共 API 头文件供外部嵌入；对外暴露的是 **网络协议**（GameStream/RTSP）和 **HTTP REST API**（47990）。
2. **协议兼容层是“复用 moonlight-common-c 的解析器”而不是自研**：Sunshine 直接把 moonlight-common-c 的 `src/Input.h`、`src/Rtsp.h`、`src/RtspParser.c`、`src/Video.h`、`nanors/rs.c` 编进自身（`cmake/compile_definitions/common.cmake:136-142`），并在 `src/compat/moonlight.h` 里以 `extern "C"` 引入 `Limelight-internal.h`。这意味着 **Sunshine 与 Moonlight 的线上格式天然同源**，也意味着它的协议实现与 moonlight-common-c 的版本强耦合。
3. **编码器实现已不再位于 `src/video` 目录**（任务描述中的 `video/` 目录在当前 HEAD 不存在）。编码器定义集中在 `src/video.cpp`（`encoder_t` 表、探测、FFmpeg 封装），NVENC 走独立的 `src/nvenc/`（含多 SDK 版本动态工厂），VAAPI/Vulkan/CUDA 在 `src/platform/linux/`，VideoToolbox 在 `src/platform/macos/vt_encoder.mm`。详见 §4。
4. **输入注入在 2026 年的实现已经商业化外置**：键盘/鼠标/手柄统一走 `libvirtualhid`（**LizardByte 的可选付费驱动**，`CMakeLists.txt:13` 要求最低版本 `2026.914.1218.10`）。无有效许可证时回退到 **SendInput（键鼠）+ ViGEmBus（手柄，已 EOL）**，能力受限。这对 EasyRemote 是**许可与供应链风险**，不是纯技术细节，详见 §7.3 与 §10。
5. **许可证是 GPL-3.0-only**（`CMakeLists.txt` `set(PROJECT_LICENSE "GPL-3.0-only")`；`LICENSE` 为 GPLv3 全文）。官方 `docs/legal.md` 明确“可在商业场景使用、但不授予分发其中编解码器的权利”。若 EasyRemote 分发修改版 Sunshine，**必须整体按 GPLv3 开源并提供对应源码**；若只作为独立进程随包分发且不改动，义务限于“分发二进制 + 提供源码/书面报价”，但仍需评估“聚合”与“衍生”的边界。详见 §10。
6. **推荐的工程边界**（§11 展开）：把 Sunshine 当作 **可替换的“主机端 Agent 参考实现”**——要么（A）Fork 并接受 GPLv3；要么（B）不改它，另写控制面（配对、鉴权、会话编排、Web/客户端 API），Sunshine 仅作为“兼容 Moonlight 客户端”的旁路进程；要么（C）只借鉴协议与采集/编码经验，自研主机端。**直接照搬代码进闭源产品是最高风险路径**。

---

## 1. 研究方法与可追溯性

### 1.1 取材方式

| 步骤 | 做法 | 说明 |
|---|---|---|
| 克隆 | `git clone --depth 1 --single-branch https://github.com/LizardByte/Sunshine.git /tmp/research/sunshine` | 未使用 `--recurse-submodules`（磁盘受限） |
| 版本固定 | `git log -1 --format='%H %ad %s' --date=iso` | `738edb646494753fed1a4e4155389ae8e6e11fba`，2026-11-28 00:30:41 -0500 |
| 结构盘点 | `ls`、`find`、`wc -l` | 见 §3 |
| 关键实现 | 逐文件 `grep -n` + 定向区间阅读（`awk 'NR>=a&&NR<=b'`） | 所有行号引用基于上述 commit |
| 文档交叉验证 | `docs/configuration.md`、`docs/legal.md`、`docs/api.md`、`DOCKER_README.md` | 用于确认默认值与端口 |
| 清理 | `rm -rf /tmp/research/sunshine` | 调研结束后执行（见 §15 操作记录） |

### 1.2 引用格式

正文中形如 `src/stream.cpp:26-60` 的引用，指向本 commit 下的真实文件行号。文末“来源”给出 **commit 固定的 GitHub URL**（`blob/<sha>/<path>`），保证任何人可复现到同一份代码。

### 1.3 本文不承诺的内容

- 未在真机上跑通的实际帧率、延迟、画质数据（本文是**源码与文档级**分析）。
- 各 GPU/驱动/OS 组合下的编码器可用性（只能给出代码中的判定逻辑与声明矩阵，实测需硬件）。
- 商业法律结论（本文只陈述许可证文本与官方 FAQ 的事实，法律判断请咨询律师）。

---

## 2. 产品定位与运行形态

### 2.1 它到底是什么

`CMakeLists.txt` 的 `project()` 描述是 “Self-hosted game stream host for Moonlight”，`PROJECT_FQDN` 为 `dev.lizardbyte.app.Sunshine`，`PROJECT_LICENSE` 为 `GPL-3.0-only`。也就是说：

- **角色**：主机端（被控端）串流服务，等价于 NVIDIA GameStream 的宿主；
- **客户端**：官方配套是 Moonlight 生态（PC/Android/iOS/嵌入式）；
- **配置面**：内置 Web UI（`src_assets/common/assets/web`，Vue 构建产物嵌入二进制），默认 `https://localhost:47990`（`docs/getting_started.md:668`）。

### 2.2 进程与线程模型（源码级）

`src/main.cpp` 是唯一入口，主要阶段：

1. 解析命令行/配置，初始化日志、平台层（`platf::init()`）；
2. 启动 **HTTP/HTTPS 服务**（`nvhttp::start()`，GameStream 侧 47984/47989）与 **Web UI 服务**（`confighttp::start()`，47990）；
3. 启动 **RTSP 服务**（`rtsp_stream::start()`，48010）；
4. 启动 **控制通道 ENet 主机**（`stream::control_server_t`，47999/UDP）；
5. 启动 UPnP、托盘、权限检查等辅助线程。

一次串流的线程结构（`src/video.cpp`、`src/stream.cpp`、`src/audio.cpp`）：

```
main
├─ nvhttp (HTTPS) ── /pair /launch /resume /cancel
├─ confighttp (HTTPS) ── Web UI + /api/*
├─ rtsp (TCP 48010) ── OPTIONS/DESCRIBE/SETUP/ANNOUNCE/PLAY
├─ control_server (ENet, UDP 47999)
│    └─ iterate() 线程：收包 → 按 message type 分发
└─ session (每次串流)
     ├─ video::capture 线程        （采集，平台相关）
     ├─ video::encode 线程/同线程   （编码；PARALLEL_ENCODING 决定是否并行）
     ├─ stream::video_sender       （UDP 47998，FEC + 加密 + RTP 头）
     ├─ audio::capture 线程        （平台音频采集）
     ├─ audio::encode 线程         （Opus multistream）
     ├─ stream::audio_sender       （UDP 48000，CBC + FEC）
     └─ input::init/passthrough    （控制通道里解出的输入包 → 平台注入）
```

> 说明：上图为**源码结构归纳**，线程名取自 `platf::set_thread_name("video::capture")`、`"audio::encode"` 等调用点（`src/video.cpp`、`src/audio.cpp`）。具体线程数量随 `PARALLEL_ENCODING` 标志与平台变化。

### 2.3 与竞品（UU 远程）的形态差异（事实层面）

| 维度 | Sunshine | UU 远程（公开信息） |
|---|---|---|
| 协议 | GameStream/RTSP（Moonlight 生态） | 私有协议（**待确认**，未见公开规范） |
| 主机端形态 | 单进程 + Web UI + 系统服务/托盘 | 客户端内嵌服务（**待确认**） |
| 开源 | GPL-3.0-only | 闭源 |
| 输入虚拟化 | libvirtualhid（付费）/ViGEmBus/SendInput | **待确认** |

> UU 远程列仅作定位参考，除“闭源”外均标注待确认，不作为本文论据。

---

## 3. 仓库与目录结构

### 3.1 顶层

```
Sunshine/
├─ CMakeLists.txt            # 项目定义、依赖（CPM）、版本、LICENSE 常量
├─ cmake/                    # 平台编译定义、目标、依赖
├─ src/                      # 全部 C++ 源码（核心）
├─ src_assets/               # Web UI（Vue）、图标、语言包
├─ docs/                     # 官方文档（configuration.md / api.md / legal.md ...）
├─ packaging/                # deb/rpm/flatpak/appimage/msi/pkg 等打包
├─ third-party/              # nvfbc、lizardbyte-common、dockle
├─ tests/                    # 单元测试（本次不关注，且任务禁止改动）
└─ tools/                    # 辅助脚本
```

### 3.2 `src/` 模块清单（按职责）

| 文件/目录 | 行数量级 | 职责 |
|---|---|---|
| `main.cpp` | ~1000+ | 进程入口、子系统启动/关闭、信号处理 |
| `config.cpp/.h` | 2180 / — | 配置模型（`sunshine.conf` key=value）、默认值、持久化 |
| `nvhttp.cpp/.h` | 1946 | GameStream HTTPS 服务：`/serverinfo`、`/pair`、`/launch`、`/resume`、`/cancel`；证书与配对库 |
| `rtsp.cpp/.h` | 1411 | RTSP 服务端：SDP、SETUP、ANNOUNCE 参数解析、PLAY |
| `stream.cpp/.h` | 2464 | 控制通道（ENet）、视频/音频发送线程、FEC、报文头、加密、统计 |
| `video.cpp/.h` | 4152 / 965 | 编码器表、探测/回退、FFmpeg 会话、采集-编码流水线、显示切换、HDR/色彩协商 |
| `audio.cpp/.h` | 358 | Opus multistream 编码、音频流配置表 |
| `input.cpp/.h` | 2640 | 输入包解析/校验/批处理/分发（键鼠、手柄、触摸、笔） |
| `crypto.cpp/.h` | 573 | OpenSSL 封装：X.509 校验、AES-128-GCM/CBC |
| `confighttp.cpp/.h` | 2647 | Web UI 与 `/api/*` REST 服务、Basic 认证、CSRF |
| `network.cpp/.h` | 302 | ENet 初始化/地址映射/端口偏移 |
| `display_device.cpp/.h` | — | 显示器配置切换抽象（分辨率/刷新率/HDR/主显示器） |
| `platform/` | — | 三平台实现（见 3.3） |
| `nvenc/` | — | NVENC 专用实现（动态加载多版本 SDK） |
| `compat/moonlight.h` | 14 | 以 C++ 方式引入 moonlight-common-c 内部头 |
| `move_by_copy.h`/`stat_trackers.*`/`thread_safe.h` 等 | — | 基础设施 |

### 3.3 `src/platform/` 三平台结构

```
src/platform/
├─ common.h                     # 平台抽象接口（display_t / audio_control_t / input_t / encode_device_t）
├─ permissions.cpp/.h           # 权限探测（macOS 屏幕录制/辅助功能、Linux 组权限等）
├─ virtualhid_input.cpp/.h      # libvirtualhid 统一输入后端（三平台共用）
├─ windows/
│   ├─ display_base.cpp         # 显示枚举、display() 工厂、D3D 公共逻辑
│   ├─ display_vram.cpp         # DXGI Desktop Duplication（GPU 路径，2205 行）
│   ├─ display_ram.cpp          # DXGI Desktop Duplication（CPU 路径）
│   ├─ display_wgc.cpp          # Windows.Graphics.Capture（beta，356 行）
│   ├─ audio.cpp                # WASAPI 采集（1500+ 行）
│   ├─ input.cpp                # ViGEmBus + virtualhid 手柄、输入上下文（1351 行）
│   ├─ misc.cpp/.h              # 设备/驱动查询、display 相关辅助
│   ├─ publish.cpp              # 发布/发现（mDNS 相关）
│   └─ nvprefs/                 # NVIDIA 驱动偏好（HAGS 等）
├─ linux/
│   ├─ x11grab.cpp              # X11 XShm/XGetImage 采集
│   ├─ kmsgrab.cpp              # DRM/KMS 采集（cap_sys_admin）
│   ├─ wlgrab.cpp               # wlroots screencopy（Wayland）
│   ├─ portalgrab.cpp           # xdg-desktop-portal + PipeWire
│   ├─ kwingrab.cpp             # KWin ScreenCast
│   ├─ wayland.cpp              # wl_display 封装、输出枚举
│   ├─ vaapi.cpp                # VA-API 编码设备
│   ├─ cuda.cpp / cuda.cu       # CUDA/NVENC 设备（含 NvFBC 相关）
│   ├─ vulkan_encode.cpp        # Vulkan Video 编码
│   ├─ pipewire.cpp             # PipeWire 帧源
│   ├─ audio.cpp                # PulseAudio（pa_simple）采集
│   ├─ input/virtualhid.cpp     # Linux 侧 libvirtualhid 能力探测
│   └─ misc.cpp                 # 采集源探测/选择、display() 分发
└─ macos/
    ├─ display.mm               # display() 实现：优先 ScreenCaptureKit，回退 AVFoundation
    ├─ sc_capture.mm/.h         # ScreenCaptureKit（SCStream）实现
    ├─ sc_capture_loop.cpp/.h   # 帧分发循环
    ├─ av_video.m/.h            # AVCaptureScreenInput（旧路径/回退）
    ├─ vt_encoder.mm/.h         # VideoToolbox 编码
    ├─ av_audio.mm              # CoreAudio tap / 聚合设备采集
    ├─ microphone.mm            # 麦克风
    ├─ input.cpp                # 仅鼠标位置查询 + 能力探测（70 行）
    └─ misc.mm                  # 平台杂项
```

### 3.4 任务描述与真实源码的三处偏差（必须记录下来）

| 任务描述 | 真实源码 | 影响 |
|---|---|---|
| “`video`（编码器 DXGI/NVENC/VideoToolbox/VAAPI/软件）” 为一个目录 | **不存在 `src/video/` 目录**；仅 `src/video.cpp/.h`，NVENC 在 `src/nvenc/`，VAAPI 在 `src/platform/linux/vaapi.cpp`，VT 在 `src/platform/macos/vt_encoder.mm` | 评估工作量时不能按“一个目录”估 |
| “`platform/`（windows/linux/macos）” 三分 | 实际还有 `src/platform/common.h`、`permissions.*`、`virtualhid_input.*` 三个跨平台层 | 输入/权限是跨平台统一层，不是各平台各写一套 |
| “输入：SendInput/CGEvent/uinput” | 当前 HEAD 的键鼠注入统一在 `libvirtualhid` 内部；Sunshine 源码内**不再出现** `SendInput` 调用（仅语言包文案与 `input.h` 注释提及回退语义），macOS 侧 `input.cpp` 只用 `CGEventCreate` 读鼠标位置 | 若 EasyRemote 参考“SendInput/uinput”方案，参考的是**历史版本**，不是当前 HEAD |

> 验证方式：`grep -rn 'SendInput' src/` 仅命中注释；`grep -rn '/dev/uinput' src/` 仅命中 `src/platform/linux/misc.cpp:160` 的权限检查；`ls src/video` 报 No such file or directory。

---

## 4. 屏幕采集

### 4.0 抽象层：`platf::display_t`

三平台采集实现都实现 `src/platform/common.h` 中的接口：

- `display_t`：`init()`、`capture(img, timeout)`、`width/height`、`display_name`、`make_avcodec_encode_device(pix_fmt)`、`make_nvenc_encode_device(pix_fmt)`、`make_vt_encode_device(pix_fmt)`、`get_hdr_metadata()`、`is_hdr()` 等；
- `mem_type_e`：内存类型标签，决定“采集数据留在哪里”，是零拷贝路径的关键：
  - `system`：CPU 内存（软件编码、或需要 fallback 时）；
  - `dxgi`：Windows D3D11 纹理；
  - `vaapi`：Linux VA-API surface；
  - `cuda`：Linux CUDA 设备内存（NVENC/NvFBC）；
  - `videotoolbox`：macOS CVPixelBuffer。
- `pix_fmt_e`：`nv12`、`p010`（10bit 4:2:0）、`ayuv`（packed 4:4:4）、`yuv444p16`（planar 4:4:4 10bit）、`unknown`。

编码器通过 `encoder_platform_formats_*`（`src/video.cpp:824-1560`）声明自己接受哪种 `mem_type` 与 `pix_fmt`，例如 Windows NVENC 用 `platf::mem_type_e::dxgi` + `nv12/p010/ayuv/yuv444p16`（`src/video.cpp:826-833`）；Linux VAAPI 用 `AV_HWDEVICE_TYPE_VAAPI` + `AV_PIX_FMT_VAAPI`，仅 `NV12/P010`（`src/video.cpp:1397-1408`）。

> 重要结论：**采集与编码是“按 mem_type 配对”的**。选择软件编码时，采集必须能产出 CPU 内存；选择 VAAPI 时，采集必须能导出 DMA-BUF/VA surface。这决定了各平台“哪些采集后端 × 哪些编码器”可以组合，也是 Sunshine 在 Linux 上最容易出问题的区域。

### 4.1 Windows

#### 4.1.1 DXGI Desktop Duplication（默认，`ddx`）

- 类层次：`display_base_t` → `display_vram_t`（`display.h:581`）→ `display_ddup_vram_t`（`display.h:712`）；CPU 路径 `display_ram_t`（`display.h:536`）→ `display_ddup_ram_t`（`display.h:678`）。
- 桌面复制封装：`class duplication_t`（`display.h:635`，封装 `IDXGIOutputDuplication`）；鼠标指针形状由 `struct cursor_t` / `class gpu_cursor_t`（`display.h:218/242`）处理。具体 `AcquireNextFrame`/`ReleaseFrame` 调用点在 `display_vram.cpp` 内（本文未逐行标注，**待确认** 精确行号）。
- 采集到的桌面纹理经 D3D11 像素着色器转换为编码器可吃的 NV12/P010/AYUV/YUV444P16（`display_vram.cpp:141-150` 列出各转换 shader blob；`init_output()` 在 `display_vram.cpp:601`）。桌面源格式随 HDR/驱动变化（代码中存在 FP16 相关处理与 `fp16_sdr_gamma_encoded` 配置；具体格式判定 **待确认**）。
- 限制与已知坑（源码/文档可见）：
  - 独占全屏/DXGI 模式切换、分辨率变化会触发复制会话重建；
  - HDR 桌面的 FP16 抓取需要正确的 gamma 处理，配置项 `fp16_sdr_gamma_encoded`（`src/config.h` video_t）用于修正“SDR 桌面被以 FP16 抓取”的偏暗问题（`docs/configuration.md:2442-2445`）；
  - NVIDIA 驱动历史 bug 与“realtime”优先级相关，`display_base.cpp:694` 有明确注释。

#### 4.1.2 Windows.Graphics.Capture（`wgc`，beta）

- `display_wgc.cpp:108`：`winrt::GraphicsCaptureSession::IsSupported()` 判定可用性；
- `display_wgc.cpp:129-130`：`IGraphicsCaptureItemInterop::CreateForMonitor()` 绑定具体显示器；
- `display_wgc.cpp:142`：`Direct3D11CaptureFramePool::CreateFreeThreaded(..., 2, item.Size())`，双缓冲；
- `display_wgc.cpp:144`：`FrameArrived` 回调驱动；
- `display_wgc.cpp:150`：可选关闭黄色边框（`IsBorderRequired`）；
- `display_wgc.cpp:159-165`：尝试把 `MinUpdateInterval` 设为 4ms（250Hz）；失败时告警“可能被限制到 60fps”；
- 光标：`display_wgc.cpp:246-247` 通过 `IsCursorCaptureEnabled` 控制。

**关键限制**：官方文档明确 `wgc` “not compatible with the Sunshine service”（`docs/configuration.md:2430-2432`）——即不能跑在 Session 0 的 Windows 服务里，只能跑在交互式用户会话。这对“以服务方式常驻”的产品形态是硬约束。

#### 4.1.3 选择逻辑

`src/platform/windows/display_base.cpp:1029-1062`：

```cpp
if (config::video.capture == "ddx" || config::video.capture.empty()) {
  if (hwdevice_type == mem_type_e::dxgi) { ... display_ddup_vram_t ... }
  else if (hwdevice_type == mem_type_e::system) { ... display_ddup_ram_t ... }
}
if (config::video.capture == "wgc" || config::video.capture.empty()) {
  if (hwdevice_type == mem_type_e::dxgi) { ... display_wgc_vram_t ... }
  else if (hwdevice_type == mem_type_e::system) { ... display_wgc_ram_t ... }
}
return nullptr;
```

即：**默认先 DDUP，失败再 WGC**（空 capture 时两者都尝试）。注意 `init()` 返回 0 表示成功，代码以 `!disp->init(...)` 判定成功（Sunshine 的 `init` 约定是返回 0 成功，与常见相反，阅读时易误判）。

### 4.2 macOS

主路径是 **ScreenCaptureKit**（macOS 14+），回退是 **AVFoundation `AVCaptureScreenInput`**。

`src/platform/macos/display.mm:536-585`：

```objc
if (@available(macOS 14.0, *)) {
  if (sckit::backend_policy().take_stream_start_failure()) { ... "using AVFoundation for this display" ... }
  else if ([SCCapture isAvailable]) {
    ... display->sc_capture = [[SCCapture alloc] initWithDisplay:display_id frameRate:config.framerate];
    ... pixel_format = videotoolbox_pixel_format(config);
    return display;
  }
}
// fallback
display->av_capture = [[AVVideo alloc] initWithDisplay:... frameRate:...];
```

ScreenCaptureKit 配置（`sc_capture.mm:258-286`）：

| 参数 | 值 | 说明 |
|---|---|---|
| `SCContentFilter` | `initWithDisplay:excludingWindows:@[]` | 单显示器整屏，不排除窗口 |
| `width/height` | 由 `frameWidth/frameHeight`（可被请求分辨率覆盖） | 缩放由 SCK 完成（`preservesAspectRatio = YES`） |
| `pixelFormat` | `kCVPixelFormatType_32BGRA` 或 `420v`/`x420`（10bit） | 8bit 走 BGRA；VideoToolbox 路径走 NV12/P010 |
| `showsCursor` | `YES` | 光标由系统合成 |
| `captureResolution` | `SCCaptureResolutionBest` | |
| `minimumFrameInterval` | `CMTimeMake(9, fps*10)` | 略小于 1/fps，避免与 WindowServer 节拍打架 |
| `queueDepth` | `8` | 显式请求文档上限 |

10bit 特例（`sc_capture.mm:287-300`）：Apple 文档只保证 BGRA/l10r/420v/420f，Sunshine 尝试未文档化的 `x420`，被拒绝则回退 8bit `420v`（VideoToolbox 允许 8bit 输入喂 Main10 编码会话）。

限制：

- 需要 **屏幕录制权限**（TCC）。`src/platform/permissions.cpp` 有专门的权限探测/请求模块，Web UI 里对应 `/api/permissions`、`/api/permissions/request`（`confighttp.cpp:2605-2606`）。
- 首次运行会弹系统授权框；服务化部署在 macOS 上必须预授权（**待确认** 具体 TCC 条目与 MDM 配置方法，本次未验证）。
- macOS 26/未来版本对 SCK 的行为变化未验证（**待确认**）。

### 4.3 Linux（最碎片化）

#### 4.3.1 采集源探测与优先级

探测在 `src/platform/linux/misc.cpp:1460-1520`，按顺序尝试并置位 `sources[source::X]`：

1. `NVFBC`（`verify_nvfbc()`，仅 NVIDIA + CUDA 路径）；
2. `WAYLAND`（`verify_wl()`，wlroots screencopy）；
3. `KMS`（`verify_kms()`，DRM/KMS）；
4. `X11`（`verify_x11()`）；
5. `KWIN`（`verify_kwin()`）；
6. `PORTAL`（`verify_portal()`）。

但 `display()` 的分发顺序不同（`misc.cpp:1379-1425`）：**KMS > NVFBC(仅 cuda) > WAYLAND > X11 > PORTAL > KWIN**。因此当 KMS 与 Wayland 同时可用时，实际选 KMS。

用户可用 `capture = nvfbc|wlr|kms|kwin|portal|x11` 强制指定（`docs/configuration.md:2366-2432`）。

#### 4.3.2 X11（`x11grab.cpp`，1210 行）

- 用 **XRandR** 枚举输出（`XRRGetScreenResources`/`XRRGetOutputInfo`/`XRRGetCrtcInfo`，`x11grab.cpp:83-110`）；
- 抓图两条路：**xcb-shm**（`xcb_shm_get_image`，`x11grab.cpp:186-226`）与 **XGetImage** 兜底（`x11grab.cpp:169`）；
- 支持 `mem_type_e::system / vaapi / cuda` 三种输出（`x11grab.cpp:955-956`：`hwdevice_type != system && != vaapi && != cuda` 直接拒绝）；
- 官方文档称“最慢、最 CPU 密集”，建议能不用就不用。

#### 4.3.3 KMS/DRM（`kmsgrab.cpp`，2301 行）

- 需要 `cap_sys_admin`（`kmsgrab.cpp:53-64` 的 `class cap_sys_admin` 在读取 framebuffer 前临时提权，读完立即 `drop_drm_worker_privileges()`，`misc.cpp:1398`）；
- 用 `drmModeGetFB2`/`drmModeGetFB` 拿 framebuffer + modifier（`kmsgrab.cpp:113-126`），再把 GEM handle 通过 EGL/DMA-BUF 导入 GPU；
- 直接产出 GPU 纹理，**不经 CPU**，是 Linux 下最省带宽的路径；
- 限制：只能抓“扫描输出（scanout）”内容；Wayland 合成器若无直出可能黑屏/花屏；Flatpak 场景文档明确不建议（`docs/configuration.md:2411`）。

#### 4.3.4 wlroots screencopy（`wlgrab.cpp`，978 行）

- 官方文档称走 wlr-screencopy-unstable-v1（`docs/configuration.md:2395-2398`）；源码中可见 `wlr-export-dmabuf`、`xdg_output` 等 wire 与 DMA-BUF/SHM 帧处理（`wlgrab.cpp:362-389`），具体协议绑定清单 **待确认**（未逐行读 wayland protocol 生成代码）；
- 支持 DMA-BUF 与 SHM 两种帧源（`wlgrab.cpp:40-95` 的 `shm_layout`/`convert_shm_frame`）；
- `wlgrab.cpp:362` 注释点出关键限制：“Cross-GPU NVENC cannot import tiled dmabufs”，即跨 GPU 且 tiled 修饰符时无法零拷贝；
- 若输出刷新率 ≥ 1.5× 串流帧率，可按合成器 compositor 的帧事件抓（避免重复帧）。

#### 4.3.5 XDG Portal + PipeWire（`portalgrab.cpp`，1299 行）

- 通过 DBus 与 `org.freedesktop.portal.Desktop` 交互（`portalgrab.cpp:31-38`），接口 `ScreenCast` + `RemoteDesktop`；
- 先尝试 RemoteDesktop+ScreenCast 组合会话，失败回退 ScreenCast-only（`portalgrab.cpp:472-533`）；
- 最终 `OpenPipeWireRemote` 拿到 fd（`portalgrab.cpp:903`），由 `pipewire.cpp`（1683 行）消费；
- 支持 RestoreToken（`/api/reset-portal-token`，`confighttp.cpp:2602`）以避免每次弹授权框；
- 这是 Flatpak/沙箱环境的推荐路径。

#### 4.3.6 KWin ScreenCast（`kwingrab.cpp`，757 行）

KDE 专用直连；文档警告 Flatpak 下需 `KWIN_WAYLAND_NO_PERMISSION_CHECKS=1`（有安全影响）。同时 `packaging/linux/flatpak` 里有 `libvirtualhid`/`moonlight-common-c` 的 CPM 源覆盖，说明 Flatpak 是其一等公民构建目标之一。

#### 4.3.7 NvFBC（`third-party/nvfbc`）

NVIDIA Frame Buffer Capture，直接抓 GPU 帧缓冲；文档注明“不支持原生 Wayland，也不支持 XWayland”（`docs/configuration.md:2390-2393`）。仅当 `mem_type == cuda` 才会被选中（`misc.cpp:1391`）。

### 4.4 多显示器与显示切换

| 能力 | 实现 | 说明 |
|---|---|---|
| 选择串流哪块屏 | `config::video.output_name` + `display_device::map_output_name()`（`video.cpp:1725`） | Linux 用连接器名（`DP-0`），Windows 用设备名，macOS 用 display id（`docs/configuration.md:1029-1057`） |
| 运行中显示器变化 | `refresh_displays()`（`video.cpp:1723`）+ `capture_display_switches().poll(switch_display_event)`（`video.cpp:1813`） | 显示器热插拔/被移除时重新枚举并尽量保持原选择 |
| 流中切换显示器 | `display_switch_state_t` + `video_capture_groups.h` 的采集组池 | 允许在采集线程组之间切换而不重建整个会话（具体触发入口 **待确认**：未在 UI 中找到“运行中切屏”按钮，可能在 `/api/` 之外） |
| 分辨率/刷新率/HDR 自动匹配 | `config::video.dd`（`config.h` `struct dd_t`） | 选项：`configuration_option`（disabled/verify_only/ensure_active/ensure_primary/ensure_only_display）、`resolution_option`（disabled/automatic/manual）、`refresh_rate_option`、`hdr_option`、`mode_remapping` |
| 会话结束还原 | `config_revert_delay`、`config_revert_on_disconnect` | 断连后延迟还原显示设置 |

> 对 EasyRemote 的启示：**“串流前把主机显示器切到目标分辨率/刷新率/HDR”是体验强相关功能**，Sunshine 用独立的 `display_device` 抽象实现（Windows 走 DisplayConfig API，Linux 走 DRM/xrandr，macOS 走 CoreGraphics；具体分支 **待确认**，本次未逐行读 `display_device.cpp`）。

### 4.5 采集→编码的内存路径（决定“零拷贝”与否）

```
Windows:  IDXGIOutputDuplication ──► ID3D11Texture2D ──►(D3D11 shader 转 NV12/P010/AYUV)──► NVENC/FFmpeg(D3D11VA)
                                       └─(system 路径)──► staging texture → memcpy → CPU → libx264/libx265
Linux:    KMS dmabuf ─► EGLImage ─► GL texture ─► VAAPI surface / CUDA ─► 编码器
          X11 (xcb-shm) ─► CPU 内存 ─► (可选)上传 VAAPI/CUDA ─► 编码器
macOS:    SCStream (CVPixelBuffer, 420v/x420) ─► CVPixelBuffer ─► VTCompressionSession
          AVFoundation (CMSampleBuffer) ─► CVPixelBuffer ─► VTCompressionSession
```

真正的“零拷贝”在：Windows DDUP+NVENC(D3D11)、Linux KMS+VAAPI/CUDA、macOS SCK+VideoToolbox。其余组合至少有一次转换或一次 CPU 往返。

---

## 5. 编码

### 5.1 编码器清单（源码事实）

`src/video.cpp:1603-1621`：

```cpp
static const std::vector encoders {
#ifndef __APPLE__
  &nvenc,
#endif
#ifdef _WIN32
  &quicksync, &amdvce, &mediafoundation,
#endif
#if defined(__linux__) || ...
  #ifdef SUNSHINE_BUILD_VULKAN
    &vulkan,
  #endif
  &vaapi,
#endif
#ifdef __APPLE__
  &videotoolbox,
#endif
  &software
};
```

平台可用性：

| 编码器 | Windows | Linux/FreeBSD | macOS | 底层 |
|---|---|---|---|---|
| `nvenc` | ✅（**原生 NVENC SDK**，`src/nvenc/`，D3D11 输入） | ✅（**FFmpeg `*_nvenc` + CUDA 输入**，`video.cpp:868+`） | ❌ | NVIDIA |
| `quicksync` | ✅（`*_qsv`） | ❌ | ❌ | Intel QSV/oneVPL |
| `amdvce` | ✅（`*_amf`） | ❌ | ❌ | AMD AMF |
| `mediafoundation` | ✅（`*_mf`） | ❌ | ❌ | Windows Media Foundation |
| `vulkan` | ❌ | ✅（`SUNSHINE_BUILD_VULKAN`，`*_vulkan`） | ❌ | Vulkan Video |
| `vaapi` | ❌ | ✅（`*_vaapi`，含 `mpeg2_vaapi`） | ❌ | VA-API |
| `videotoolbox` | ❌ | ❌ | ✅（`*_vt`） | VideoToolbox |
| `software` | ✅ | ✅ | ✅（`libx264`/`libx265`；AV1 需编译开关） | FFmpeg |

> 注意：Windows 的 NVENC 是**自带 SDK 实现**（`src/nvenc/nvenc_d3d11*.cpp`），不是 FFmpeg 的 `h264_nvenc`；Linux 才是 FFmpeg 封装。这一非对称会让“统一编码参数”的抽象变复杂。

### 5.2 `encoder_t` 数据结构

`src/video.h:384-500`：

- `name`：配置与日志中的名字（`nvenc`/`vaapi`/`software`…）；
- `platform_formats`：`encoder_platform_formats_{nvenc,avcodec,vt}`，声明 `mem_type` 与 8/10bit、4:4:4 的 `pix_fmt`；
- `codec_t av1/hevc/h264/mpeg2/h263p`：每编码格式一组
  - `common_options` / `sdr_options` / `hdr_options` / `sdr444_options` / `hdr444_options` / `fallback_options`（FFmpeg `AVDictionary` 选项）；
  - `name`：FFmpeg 编码器名（如 `hevc_nvenc`）；
  - `capabilities`（`std::bitset<MAX_FLAGS>`）：`PASSED`、`REF_FRAMES_RESTRICT`、`DYNAMIC_RANGE`、`YUV444`、`DYNAMIC_RANGE_YUV444`、`VUI_PARAMETERS`（`video.h:390-398`）；
- `flags`（`video.cpp:415-434`）：`PARALLEL_ENCODING`、`H264_ONLY`、`LIMITED_GOP_SIZE`、`SINGLE_SLICE_ONLY`、`CBR_WITH_VBR`、`RELAXED_COMPLIANCE`、`NO_RC_BUF_LIMIT`、`REF_FRAMES_INVALIDATION`、`ALWAYS_REPROBE`、`YUV444_SUPPORT`、`ASYNC_TEARDOWN`、`FIXED_GOP_SIZE`。

### 5.3 探测与回退（`probe_encoders`，`video.cpp:3662-3900`）

流程（源码归纳）：

1. `allow_encoder_probing(display_device::enumerate_devices())`：Windows 上若无活动显示器则**拒绝探测**，否则会锁死/搞坏 DXGI（`video.cpp:51-72`）。
2. 若上次选定的编码器仍可缓存且平台不要求重新枚举，直接返回（`is_encoder_probe_cacheable`）。
3. 若用户显式配置了 `encoder = xxx`：只在同名编码器上 `validate_encoder()`；失败则报 `Couldn't find any working encoder matching [xxx]` 并继续自动挑。
4. 若 `hevc_mode >= 2` 或 `av1_mode >= 2`（客户端/配置强制要求该编码），先只在该编码通过的编码器里挑，且按 mode 校验 profile 能力：
   - `mode == 5`：需 `DYNAMIC_RANGE` 或 `DYNAMIC_RANGE_YUV444`；
   - `mode == 4`：需 `DYNAMIC_RANGE_YUV444`（Rext 10bit 4:4:4）；
   - `mode == 3`：需 `DYNAMIC_RANGE`（Main10）；
   - `mode == 2`：只需 `PASSED`。
5. 否则按 `encoders` 列表顺序逐个 `validate_encoder()`，第一个成功者当选，并调用 `adjust_encoder_constraints_hevc/av1()` 把不支持的模式降级为 0。
6. 成功后 `record_encoder_probe_results()`，日志打印 `Found H.264 encoder: h264_nvenc [nvenc]` 等，并逐 flag 打印 supported/unsupported。
7. 对 `format_h264/hevc/av1` 分别记录 `encoders_by_format[]`；legacy 格式（MPEG-2/H.263+）单独走 `select_legacy_encoder()`。
8. 全失败时 `BOOST_LOG(fatal) << "Unable to find display or encoder during startup."` 并返回 -1。

`validate_encoder()`（`video.cpp:3416+`）：**真的建一个 128×128（或类似小尺寸）会话并编码若干帧**，检查 `avcodec_open2`、送帧、收包是否成功；同时探测 profile（如 HEVC Main10、4:4:4）与 RFI 能力。这就是为什么启动日志里会有一堆“可忽略的错误”。

`hevc_mode` / `av1_mode` 语义（`docs/configuration.md:2200-2240`）：

| 值 | 含义 |
|---|---|
| 0 | 依据编码器能力自动声明（推荐，默认） |
| 1 | 不声明该编码 |
| 2 | 声明 Main（8bit） |
| 3 | 声明 Main + Main10（HDR） |

> 配置解析里 `int_between_f(vars, "hevc_mode", ..., {0,3})`（`config.cpp:1664`）把取值限制在 0..3；探测代码里还保留 4/5 分支（4:4:4 Rext），属于**内部/未来扩展**，当前 CLI 配置不可达（**待确认** 是否由客户端 SDP 触发，见 §5.7）。

### 5.4 码率控制

`src/video.cpp:2501-2531`：

```cpp
auto bitrate = ((config::video.max_bitrate > 0) ? std::min(config.bitrate, config::video.max_bitrate) : config.bitrate) * 1000;
ctx->rc_max_rate = bitrate;
ctx->bit_rate = bitrate;
if (encoder.flags & CBR_WITH_VBR) { ctx->bit_rate--; } else { ctx->rc_min_rate = bitrate; }
if (!(encoder.flags & NO_RC_BUF_LIMIT)) {
  if (is_legacy_video_format(...)) ctx->rc_buffer_size = bitrate;
  else if (!hardware && (ctx->slices > 1 || config.videoFormat == format_hevc)) ctx->rc_buffer_size = bitrate / ((config.framerate * 10) / 15);
  else ctx->rc_buffer_size = bitrate / config.framerate;
}
```

要点：

- **码率来自客户端请求**（`x-nv-vqos[0].bw.maximumBitrateKbps`），主机只用 `max_bitrate` 设上限（`config::video.max_bitrate`，kbps）；
- `rc_min_rate == rc_max_rate` 的组合即 **CBR**；`CBR_WITH_VBR` 的编码器用“VBR 模式 + 略低 bit_rate”模拟 CBR；
- `rc_buffer_size ≈ bitrate/fps`，即约 **1 帧的 VBV 缓冲**——极端低延迟取向，代价是码率波动时画质骤降；
- `NO_RC_BUF_LIMIT`（VAAPI）完全不设 VBV，由驱动决定；
- `config::video.qp`（默认 28，`docs/configuration.md:2150-2170`）供不支持 CBR 的设备使用（CQP 模式）。

各后端差异：

| 后端 | 码控关键设置 | 证据 |
|---|---|---|
| NVENC（Windows 原生） | `NV_ENC_PARAMS_RC_CBR`、`NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY`、`multipass`、`spatial-aq`、`vbv_percentage_increase` | `video.cpp:894-905`；`src/nvenc/nvenc_config.h` |
| NVENC（Linux FFmpeg） | `rc=NV_ENC_PARAMS_RC_CBR`、`zerolatency=1`、`delay=0`、`surfaces=1` | `video.cpp:894-906` |
| QSV | `preset`、`forced_idr`、`gops_per_idr=1`、`header_insertion_mode=idr` | `video.cpp:993-1161` |
| AMF | `rc`/`quality`/`usage` 可配，`gops_per_idr=1`、`header_insertion_mode=idr` | `video.cpp:1112-1200` |
| VAAPI | `async_depth=1`、`idr_interval=INT_MAX`、`blbrc` 可配、`NO_RC_BUF_LIMIT` | `video.cpp:1397-1455` |
| Vulkan | `rc_mode`（driver/CQP/CBR/VBR）、`tune`、`usage=stream`、`content=rendered`、`units=0` | `video.cpp:1475-1545` |
| VideoToolbox | `AverageBitRate`；**低延迟码控下不设 `DataRateLimits`**（硬窗口会丢帧） | `vt_encoder.mm:99-114` |
| software | `preset`/`tune`；x265 `keyint=-1`；svtav1 `pred-struct=1:force-key-frames=1:mbr=0` | `video.cpp:1300-1365` |

### 5.5 关键帧 / IDR 策略

GOP（`video.cpp:2336-2350`）：

```cpp
ctx->max_b_frames = 0;
if (is_legacy_video_format(config.videoFormat)) { ctx->gop_size = 600; ctx->keyint_min = 1; }
else if (encoder.flags & FIXED_GOP_SIZE) { ctx->gop_size = 120; ctx->keyint_min = 120; }
else { ctx->gop_size = (encoder.flags & LIMITED_GOP_SIZE) ? INT16_MAX : INT_MAX; ctx->keyint_min = INT_MAX; }
ctx->flags |= AV_CODEC_FLAG_CLOSED_GOP | AV_CODEC_FLAG_LOW_DELAY;
ctx->flags2 |= AV_CODEC_FLAG2_FAST;
```

解读：

- **没有周期性 IDR**（gop_size=INT_MAX）——这是串流场景的正确选择：IDR 帧体积大、易造成卡顿，改为“按需请求”；
- 关 B 帧、开 CLOSED_GOP/LOW_DELAY，减小重排延迟；
- 需要 IDR 时通过 `encode_session_t::request_idr_frame()` 置 `force_idr`，各后端：
  - NVENC：`nvenc->encode_frame(idx, force_idr)` → `forceIntra`；
  - VideoToolbox：`VTEncodeFrameFlags_ForceKeyFrame`；
  - FFmpeg 通用：`picture->pict_type = AV_PICTURE_TYPE_I` + `frame->flags |= AV_FRAME_FLAG_KEY`（**待确认** 精确实现，在 `encode_avcodec` 内）；
- 触发 IDR 的场景：会话开始（`video.cpp:3340` `session->request_idr_frame()`）、客户端控制消息 `IDX_REQUEST_IDR_FRAME`（0x0302，`stream.cpp:1220-1224`）、解码器返回 `DR_NEED_IDR`、参考帧失效后无法用 RFI 补救、丢包统计超阈值。

**帧内刷新（Intra Refresh）**：仅 NVENC 实现，且需客户端在 SDP 里请求 `x-ss-video[0].intraRefresh=1`：

```cpp
// src/nvenc/nvenc_base.cpp:329-344
if (client_config.enableIntraRefresh != 1) return;
if (!get_encoder_cap(encode_guid, NV_ENC_CAPS_SUPPORT_INTRA_REFRESH)) return;
format_config.enableIntraRefresh = 1;
format_config.intraRefreshPeriod = 300;
format_config.intraRefreshCnt = 299;
if (get_encoder_cap(encode_guid, NV_ENC_CAPS_SINGLE_SLICE_INTRA_REFRESH)) format_config.singleSliceIntraRefresh = 1;
```

即：**每 300 帧一个刷新周期、299 帧内滚动刷新**，配合“P 帧内带 I 块”的帧类型 4（见 `stream.cpp` 短帧头的 frameType 注释）。

### 5.6 像素格式/色深/色彩空间协商

`make_encode_device()`（`video.cpp:2873-2910`）：

```cpp
auto colorspace = colorspace_from_client_config(config, disp.is_hdr());
if (config.chromaSamplingType == 1) {           // 客户端要 4:4:4
  if (!(encoder.flags & YUV444_SUPPORT)) return {};
  pix_fmt = (colorspace.bit_depth == 10) ? fmt->pix_fmt_yuv444_10bit : fmt->pix_fmt_yuv444_8bit;
} else {
  pix_fmt = (colorspace.bit_depth == 10) ? fmt->pix_fmt_10bit : fmt->pix_fmt_8bit;
}
```

- `x-nv-video[0].dynamicRangeMode` → `config.dynamicRange`（HDR）；
- `x-ss-video[0].chromaSamplingType` → 0=4:2:0，1=4:4:4；
- 编码 profile 选择：H.264 走 `select_h264_profile()`（受 `amd_coder` CAVLC 影响，`video.cpp:163`）；HEVC 由 `dynamicRange`/`chromaSamplingType` 决定 Main / Main10 / Rext；AV1 决定 Main / High（`video.cpp:2306-2325`）；
- 色彩空间映射到 FFmpeg：`avcodec_colorspace_from_sunshine_colorspace(colorspace)`，软件路径再用 `sws_setColorspaceDetails` 保证转换矩阵一致（`video.cpp:322-325`）；
- 若 HDR 不被编码器支持，`resolve_dynamic_range()`（`video.cpp:182-200`）会把会话**降级为 SDR**，而不是失败。

### 5.7 编码格式支持矩阵（源码声明 vs 实际可用）

| 编码 | 声明来源 | Windows | Linux | macOS | 备注 |
|---|---|---|---|---|---|
| H.264 | `video_format` 0x01 | NVENC/QSV/AMF/MF/software | NVENC/VAAPI/Vulkan/software | VideoToolbox/software | 全平台基线 |
| HEVC 8bit | 0x100 | 同上 | 同上 | 同上 | |
| HEVC Main10 | 0x200 | 需硬件支持 | 需硬件支持 | 需 macOS/硬件支持 | 受 `hevc_mode` 门控 |
| HEVC Rext 4:4:4 | 0x400/0x800 | 仅部分（NVENC 声明 `YUV444_SUPPORT`） | VAAPI 视驱动 | **未见** VT 4:4:4 声明 | 需 `chromaSamplingType=1` |
| AV1 8/10bit | 0x1000/0x2000 | NVENC(Ada+)/QSV/AMF/MF | VAAPI/Vulkan | `av1_vt`（**待确认** 硬件可用性） | 受 `av1_mode` 门控 |
| AV1 4:4:4 | 0x4000/0x8000 | 少见 | 视驱动 | 未声明 | |
| MPEG-2/H.263+ | 0x10000/0x40000 | software | software/vaapi(mpeg2) | software | Sunshine 扩展，Moonlight 主线不支持（见 Moonlight 文档 §10.3） |

> “声明”指 `encoder_t` 的 codec 名与 flag；**是否真的能编出该格式取决于硬件与驱动**，必须实测（本文标注为**待确认**的具体组合不再逐一列举）。

### 5.8 NVENC 的多版本动态工厂（Windows）

`src/nvenc/nvenc_dynamic_factory_versions.h` 声明了 `create_nvenc_d3d11_native_1100(...)`、CUDA 互操作版本等；`nvenc_shared_dll.h` + `nvenc_dynamic_factory.cpp` 在运行时加载 `nvEncodeAPI64.dll` 的不同 SDK 版本（`NVENC_FACTORY_SUFFIX`/`NVENC_SDK_VERSION` 由 CMake 注入，`cmake/compile_definitions/common.cmake:105-115`）。

工程含义：

- 好处：老驱动用老 SDK 接口，避免“升级 Sunshine 后 NVENC 直接不可用”；
- 代价：**二进制体积与符号复杂度上升**，且需要处理 SDK 结构体差异（`nvenc_base.cpp` 内大量 `NVENCAPI_MAJOR_VERSION` 判断）。

> 对 EasyRemote：如果自研主机端直接用 FFmpeg 的 `*_nvenc`，可省掉这套复杂度，但会失去对老驱动的兼容与一些底层控制（如 `singleSliceIntraRefresh`）。

---



## 6. 传输协议（GameStream / RTSP）

### 6.1 端口表（源码 + 文档双证）

| 用途 | 默认端口 | 计算方式 | 源码/文档证据 |
|---|---|---|---|
| Web UI（HTTPS） | **47990** | 固定 | `docs/getting_started.md:668` |
| GameStream HTTPS | **47984** | 基准 - 5（`PORT_HTTPS = -5`） | `src/nvhttp.h:53`；`src/nvhttp.cpp:1277`；`DOCKER_README.md:59` |
| GameStream HTTP | **47989** | 基准 + 0（`PORT_HTTP = 0`） | `src/nvhttp.h:48`；`src/config.cpp:883` |
| 视频（UDP） | **47998** | 基准 + 9（`VIDEO_STREAM_PORT = 9`） | `src/stream.h:19`；`src/rtsp.cpp:991` |
| 控制（UDP/ENet） | **47999** | 基准 + 10（`CONTROL_PORT = 10`） | `src/stream.h:20`；`src/rtsp.cpp:993` |
| 音频（UDP） | **48000** | 基准 + 11（`AUDIO_STREAM_PORT = 11`） | `src/stream.h:21`；`src/rtsp.cpp:989` |
| RTSP（TCP） | **48010** | 基准 + 21（`RTSP_SETUP_PORT = 21`） | `src/rtsp.h:27`；`src/rtsp.cpp:1333` |

- “基准”即 `sunshine.conf` 的 `port`，默认 47989（`config.cpp:883`）。所以 **改一个 `port` 会整体平移所有 GameStream 端口**，Web UI 端口仍是 47990。
- `net::map_port(offset)` 是唯一映射入口（`src/network.h:36`）。
- Docker 部署需放通 `47984-47990/tcp`、`48010`、`47998-48000/udp`（`DOCKER_README.md:59-61`）。

> 任务描述里写的“控制通道（47984/47989/48010）”不准确：**47984/47989 是 HTTPS/HTTP 的 REST 面，48010 是 RTSP**；“控制通道”特指 47999。

### 6.2 HTTPS 侧（GameStream REST）

主要处理函数（`src/nvhttp.cpp`）：`serverinfo()`（:1254）、`pair()`（:1086）、`launch()`（:1379）、`resume()`（:1497）、`cancel()`（:1594）。

- `/serverinfo` 返回字段（`nvhttp.cpp` 的 `serverinfo()`，已逐项核对）：`hostname`、`appversion = "7.1.431.-1"`（`nvhttp.h:38`）、`GfeVersion`、`uniqueid`、`HttpsPort`、`ExternalPort`、`MaxLumaPixelsHEVC`（`active_hevc_mode > 1` 时为 `"1869449984"`，否则 `"0"`）、`mac`（HTTPS+已配对才返回真实 MAC，HTTP 返回 `00:00:00:00:00:00`）、`LocalIP`（IPv6 连接时回 `127.0.0.1`）、`ServerCodecModeSupport`、`ExternalIP`（配置了才返回）、`PairStatus`、`currentgame`、`state`（`SUNSHINE_SERVER_BUSY`/`SUNSHINE_SERVER_FREE`）。
  - **`appversion` 决定了客户端走哪套协议分支**：Moonlight 的 `APP_VERSION_AT_LEAST(7,1,431)` 为真时会发 `useReliableUdp=13`、用 Gen7/Gen7Enc 控制包类型表（见 Moonlight 文档 §3.3、§10.5）。Sunshine 报的正是 7.1.431.-1，因此**默认走“ENet 可靠 UDP 控制 + 加密控制 V2”路径**。
- 客户端证书：**自签 X.509 + 证书固定（pinning）**。服务端只信任“已配对且已启用”的客户端证书，校验为字节级 `X509_cmp`（`crypto.cpp:52-83`，`nvhttp.cpp:339-367`）；过期/未生效证书被显式放行（`crypto.cpp:36-50`，为嵌入式客户端时钟不准让步）。
- 配对（4 阶段，全部在 `nvhttp.cpp`）：
  1. `getservercert`：服务端下发证书 + 16 字节 `salt`；`gen_aes_key(salt, pin)` 派生 16 字节 AES 密钥（`nvhttp.cpp:756-773`，`crypto.h:95`）；
  2. `clientchallenge`：客户端用该密钥 AES-ECB 加密随机 challenge，服务端解密后 `SHA-256`，拼上服务端随机数再加密回传（`nvhttp.cpp:787-826`）；
  3. `serverchallengeresp`：客户端回传签名；
  4. `clientpairingsecret`：客户端提交配对密钥，服务端验证签名后持久化证书（`nvhttp.cpp:873-910`）。
  - PIN 为 4 位，由用户在 Web UI 输入（`/api/pin` POST，`confighttp.cpp:1979`）。
- **启动会话的关键参数**（`nvhttp.cpp:492-545`）：
  - `rikey`：32 个 hex 字符 = 16 字节，**客户端生成的会话 AES 密钥**；
  - `rikeyid`：4 字节，作为音频 AES-CBC 的 IV 基值；
  - `uniqueid`：客户端唯一标识（用于会话/输入绑定、手柄保活）。
  - 即：**会话密钥经 HTTPS 传输，视频/音频/控制通道再用它做对称加密**。这是“传输层安全 + 应用层对称加密”的组合，而非 DTLS/SRTP。

### 6.3 RTSP 会话流程

Sunshine 的 RTSP 服务端处理 5 个方法（`rtsp.cpp:1326-1330`）：

```cpp
server.map("OPTIONS", &cmd_option);
server.map("DESCRIBE", &cmd_describe);
server.map("SETUP", &cmd_setup);
server.map("ANNOUNCE", &cmd_announce);
server.map("PLAY", &cmd_play);
```

#### 6.3.1 DESCRIBE（`rtsp.cpp:878-940`）

返回 SDP 属性（`a=` 行），关键项：

| 属性 | 含义 |
|---|---|
| `a=x-ss-general.featureFlags` | 主机平台能力位图（`platf::get_capabilities()`） |
| `a=x-ss-general.encryptionSupported` | `SS_ENC_CONTROL_V2 | SS_ENC_AUDIO`，WAN 或强制加密时再加 `SS_ENC_VIDEO`（`rtsp.cpp:900-911`） |
| `a=x-ss-general.encryptionRequested` | 默认为 `SS_ENC_CONTROL_V2`；`ENCRYPTION_MODE_MANDATORY` 时加 `SS_ENC_VIDEO | SS_ENC_AUDIO` |
| `a=x-nv-video[0].refPicInvalidation:1` | 编码器探测到支持参考帧失效（RFI）时出现 |
| `a=fmtp:97 surround-params=...` | Opus 多流布局（按 2/5.1/7.1 逐一列出，含 `streams`/`coupledStreams`/`mapping`） |
| 视频 codec 描述 | `describe_video_codecs()`：HEVC 给 `sprop-parameter-sets=AAAAAU`；AV1 给 `a=rtpmap:98 AV1/90000`；MPEG-2/H.263+ 走 98 端口（Sunshine 扩展） |

#### 6.3.2 SETUP（`rtsp.cpp:962-1027`）

- 解析 URL 中的 `streamid=audio|video|control`；
- 返回 `Session: DEADBEEFCAFE;timeout = 90`（**硬编码**，见源码）；
- 返回 `Transport: server_port=<映射后的端口>`（注意：只回 `server_port`，Moonlight 注释说“只需 `server_port` 即可”）；
- 附加头：
  - `control` 流：`X-SS-Connect-Data: <32 位会话标识>`（用于在共享 ENet 端口上区分会话，见 `control_server_t::get_session()`，`stream.cpp:669`）；
  - `audio`/`video` 流：`X-SS-Ping-Payload: <随机串>`（用于“视频/音频保活打洞”，Moonlight 侧用同一 payload 发 ping）。

#### 6.3.3 ANNOUNCE（`rtsp.cpp:1029-1300`）

客户端在 ANNOUNCE 的 SDP 里声明所有会话参数，Sunshine 逐个解析（`rtsp.cpp:1100-1200`）。这是**整个协议最关键的协商点**，参数表：

| SDP 属性（x-nv-* / x-ss-* / x-ml-*） | Sunshine 字段 | 说明 |
|---|---|---|
| `x-nv-audio.surround.numChannels` | `audio.channels` | 2/6/8 |
| `x-nv-audio.surround.channelMask` | `audio.mask` | 声道掩码 |
| `x-nv-aqos.packetDuration` | `audio.packetDuration` | **Opus 帧时长（ms）**，决定 RTP 时间戳步进 |
| `x-nv-audio.surround.AudioQuality` | `audio.flags[HIGH_QUALITY]` | 高音质（更高 Opus 码率） |
| `x-nv-general.useReliableUdp` | `controlProtocolType` | 13=ENet 可靠 UDP；1=TCP 控制通道 |
| `x-nv-video[0].packetSize` | `packetsize` | 单包负载，受主机 `stream.packetsize` 上限约束 |
| `x-nv-vqos[0].fec.minRequiredFecPackets` | `minRequiredFecPackets` | FEC 最少奇偶包数 |
| `x-nv-general.featureFlags` | `mlFeatureFlags` | Moonlight 特性位；`0x20` 表示支持音频加密 |
| `x-nv-aqos.qosTrafficType` / `x-nv-vqos[0].qosTrafficType` | `audioQosType`/`videoQosType` | DSCP 标记依据（受 `stream.dscp_tagging` 控制） |
| `x-ss-general.encryptionEnabled` | `encryptionFlagsEnabled` | `SS_ENC_*" 位掩码 |
| `x-nv-video[0].clientViewportWd/Ht` | `monitor.width/height` | 客户端视口（受 `max_stream_width/height` 约束） |
| `x-nv-video[0].maxFPS` | `monitor.framerate` | |
| `x-nv-video[0].clientRefreshRateX100` | `monitor.framerateX100` | 与 maxFPS 偏差 >1% 时被清零 |
| `x-nv-vqos[0].bw.maximumBitrateKbps` | `monitor.bitrate` | **实际码率来源** |
| `x-nv-video[0].videoEncoderSlicesPerFrame` | `monitor.slicesPerFrame` | 切片数（低延迟并行编码） |
| `x-nv-video[0].maxNumReferenceFrames` | `monitor.numRefFrames` | 参考帧数 |
| `x-nv-video[0].encoderCscMode` | `monitor.encoderCscMode` | 色彩转换模式 |
| `x-nv-vqos[0].bitStreamFormat` | `monitor.videoFormat` | 0=H.264，1=HEVC，2=AV1（**待确认** 具体取值映射，见 Moonlight `VideoFormats.c`） |
| `x-nv-video[0].dynamicRangeMode` | `monitor.dynamicRange` | HDR |
| `x-ss-video[0].chromaSamplingType` | `chromaSamplingType` | 0=4:2:0，1=4:4:4 |
| `x-ss-video[0].intraRefresh` | `enableIntraRefresh` | 仅 NVENC 生效 |
| `x-ml-video.configuredBitrateKbps` | `configuredBitrateKbps` | 客户端“配置的码率”（与 maximumBitrateKbps 可能不同） |

> 源码里大量使用 `args.at(...)`，缺参数直接 400（`rtsp.cpp:1170-1185` 的 `catch (std::out_of_range)`），因此 **Sunshine 不接受“精简版”ANNOUNCE**——这对自研客户端是硬要求。

#### 6.3.4 PLAY（`rtsp.cpp:1303-1320`）

PLAY 之后：置会话为运行态 → 启动 `video::capture`、`audio::capture` → 开始向 47998/48000 发包。RTSP 连接本身之后只做保活（timeout 90s）。

### 6.4 各通道的封装与加密

| 通道 | 传输 | 封装 | 加密算法 | IV 规则 | 证据 |
|---|---|---|---|---|---|
| 控制 | UDP/ENet（`useReliableUdp=13`）或 TCP | `control_header_v2{type,payloadLength}` | **AES-128-GCM** | V2：12 字节 IV = 4 字节 LE 序号 + `'H'` + `'C'`；V1（旧）：16 字节，首字节为序号 | `stream.cpp:580-625` |
| 视频 | UDP | RTP 头 + `NV_VIDEO_PACKET` + 负载；短帧头 `headerType=0x01` | **AES-128-GCM**（`SS_ENC_VIDEO`） | 12 字节 IV + 4 字节 frameNumber，密文末尾 16 字节 tag（`video_packet_enc_prefix_t`） | `stream.cpp:130-137`、`:2415-2435` |
| 音频 | UDP | RTP 头（payload type 97/127） | **AES-128-CBC**（`SS_ENC_AUDIO`） | IV 前 4 字节 = `avRiKeyId + sequenceNumber`（大端） | `stream.cpp:1962-1981` |
| RTSP | TCP | 标准 RTSP 文本；可选加密帧 | **AES-128-GCM**（`encrypted_rtsp_header_t` + `rtsp_cipher`） | 同控制通道序号方案 | `rtsp.cpp:131-175`、`stream.cpp:1284` |

- `SS_ENC_*` 位定义来自 moonlight-common-c（`SS_ENC_CONTROL_V2`、`SS_ENC_AUDIO`、`SS_ENC_VIDEO`），在 `rtsp.cpp:900-911` 与 `stream.cpp:1969/2415` 使用。
- 加密策略由 `stream.lan_encryption_mode` / `stream.wan_encryption_mode` 控制（0=never、1=opportunistic、2=mandatory，`config.h` 顶部常量），按对端地址是否“局域网”选择（`net::encryption_mode_for_address`）。
- **注意**：控制通道 V1/V2 的差异不只是 IV 长度，V2 还改变了“加密头类型”（`0x0001` 表示控制流、`0x0002` 表示另一类），Moonlight `ControlStream.c:27/36` 有对应断言。

### 6.5 控制消息表（Sunshine → 语义）

Sunshine 的表（`stream.cpp:44-60`）按“消息索引”定义类型值：

| 索引 | 类型值 | 名称 | 方向 | 说明 |
|---|---|---|---|---|
| 0 | 0x0305 | START_A | C→S | 会话开始（A） |
| 1 | 0x0307 | START_B | C→S | 会话开始（B） |
| 2 | 0x0301 | INVALIDATE_REF_FRAMES | C→S | 负载为 `int64 first,last`，触发 RFI |
| 3 | 0x0201 | LOSS_STATS | C→S | `int32 count, time_ms, ?, lastGoodFrame`；Sunshine **只记日志**（`stream.cpp:1205-1218`） |
| 5 | 0x0206 | INPUT_DATA | C→S | 长度前缀 + 密文（GCM），解密后交 `input::passthrough` |
| 6 | 0x010b | RUMBLE_DATA | S→C | 手柄震动 |
| 7 | 0x0109 | TERMINATION | S→C | 终止原因 |
| 8 | 0x0200 | PERIODIC_PING | C→S | 心跳（保活/测 RTT 用） |
| 9 | 0x0302 | REQUEST_IDR_FRAME | C→S | 请求关键帧 |
| 10 | 0x0001 | ENCRYPTED | 双向 | “后续为 V2 加密包”标记 |
| 11 | 0x010e | HDR_MODE | S→C | HDR 开关 + HDR10 元数据 |
| 12 | 0x5500 | RUMBLE_TRIGGERS | S→C | Sunshine 扩展（Xbox 扳机震动） |
| 13 | 0x5501 | SET_MOTION_EVENT | S→C | 陀螺仪上报开关 |
| 14 | 0x5502 | SET_RGB_LED | S→C | DS4/DS5 灯条 |
| 15 | 0x5503 | SET_ADAPTIVE_TRIGGERS | S→C | DS5 自适应扳机 |
| 16 | 0x5504 | SET_PLAYER_LEDS | S→C | 玩家指示灯 |

> 与 Moonlight 的表并不逐项一致（Moonlight 的 Gen7 表把 `0x010e` 放在索引 8、把 termination 记为 `0x0100`），因为**双方实际按“类型值”匹配而非索引**；索引只是各自内部的数组下标。详见 Moonlight 文档 §10.5 与 §10.7 的核对表。

### 6.6 视频报文结构

```
┌─────────────── UDP payload ───────────────┐
│ RTP header (12B, 含 sequence/timestamp)    │
│ NV_VIDEO_PACKET (GameStream 视频包头)       │  ← 含 flags(SOF/EOF)、frameIndex、FEC 信息
│ [short frame header 8B]（headerType=0x01）  │  ← 仅每帧首包
│ H.264/HEVC/AV1 负载分片                     │
└────────────────────────────────────────────┘
```

- **短帧头**（`stream.cpp:104-120`，8 字节）：`headerType(0x01)` + `frame_processing_latency(1/10 ms)` + `frameType` + `lastPayloadLen` + 2 保留字节。
  - `frameType`：1=普通 P、2=IDR、4=P（含帧内刷新块）、5=参考帧失效后的 P。
  - `frame_processing_latency` 是 **Sunshine 扩展**，由主机报告“帧从采集到编码完成”的耗时（0 表示重复帧或无实现），客户端用于统计主机处理延迟。
- **FEC**（`stream.cpp:801-950`）：Reed-Solomon（`reed_solomon_new/encode`，来自 moonlight-common-c 的 `nanors`）；每个 FEC block 的 `data_shards = payload/blocksize`，`parity = ceil(data*fec%/100)`；一帧最多 **4 个 FEC block**（协议 2 bit 限制，`stream.cpp:1695`），超限则本帧关闭 FEC 并告警。
- `stream.fec_percentage` 默认 20（`docs/configuration.md:2145`），局域网可调低。

### 6.7 音频报文结构

```
RTP header (payload type 97, sequence, timestamp += packetDuration)
Opus multistream 负载（CBR, 48kHz, RESTRICTED_LOWDELAY）
```

- 音频 FEC 独立于视频：**4 个数据分片 + 2 个奇偶分片**（`RTPA_DATA_SHARDS=4`、`RTPA_FEC_SHARDS=2`，见 moonlight-common-c `src/RtpAudioQueue.h:13-15`），奇偶包 payload type 为 **127**（`stream.cpp:2411-2418`）。
- 每 4 个音频包末尾发 2 个 FEC 包（`stream.cpp:1999-2023`）。

### 6.8 反馈闭环（谁在“自适应”）

```
客户端（Moonlight）                     主机（Sunshine）
  丢包/乱序统计 ──LOSS_STATS(50ms)──►  只打日志（verbose），不改码率
  FEC 解码失败 ──REQUEST_IDR_FRAME──►  置 force_idr=true，下一帧强制 IDR
  收到乱序/丢帧 ──INVALIDATE_REF_FRAMES► 调 nvenc invalidate；失败则退化为 IDR
  周期 PING ────────────────────────►  保活 + ENet RTT 统计
```

**关键事实：Sunshine 主机端不做码率自适应。** 码率在整个会话内固定为客户端请求值（受 `max_bitrate` 上限约束），`LOSS_STATS` 仅用于日志（`stream.cpp:1205-1218`）。真正的“降码率”发生在客户端侧的用户设置或（Moonlight 的）重连逻辑。

> 对 EasyRemote：若要做“弱网自动降码率”，必须在**主机端**新增闭环（例如根据 `LOSS_STATS`/FEC 状态动态改 `ctx->bit_rate` 并触发 IDR），Sunshine 现成代码不提供。

---

## 7. 输入注入

### 7.1 输入包格式（线上）

输入包从控制通道 `INPUT_DATA`（0x0206）解出后交给 `input::passthrough()`，按 magic 分发（`src/input.cpp:693-745`）。magic 常量定义在 moonlight-common-c `src/Input.h`（Sunshine 直接 include）：

| magic | 结构 | 含义 |
|---|---|---|
| 0x00000003 / 0x00000004 | `NV_KEYBOARD_PACKET` | 键按下/抬起（含 keyCode、modifiers） |
| 0x00000017 | `NV_UNICODE_PACKET` | UTF-8 文本输入（最多 32 字符） |
| 0x00000006 / 0x00000007 | `NV_REL_MOUSE_MOVE_PACKET` | 相对鼠标（Gen5） |
| 0x00000005 | `NV_ABS_MOUSE_MOVE_PACKET` | 绝对鼠标（含 x/y 与 referenceWidth/Height） |
| 0x00000008 / 0x00000009 | `NV_MOUSE_BUTTON_PACKET` | 鼠标按键（Gen5） |
| 0x00000009 / 0x0000000A | `NV_SCROLL_PACKET` | 垂直滚轮 |
| 0x55000001 | `SS_HSCROLL_PACKET` | 水平滚轮（Sunshine 扩展） |
| 0x0000000A / 0x0000000C / 0x0000000D | `NV_CONTROLLER_PACKET`/`NV_MULTI_CONTROLLER_PACKET` | 单/多手柄状态（按钮、扳机、摇杆） |
| 0x0000000D | `NV_HAPTICS_PACKET` | 震动（与多手柄包同 magic，按长度/上下文区分） |
| 0x55000002 | `SS_TOUCH_PACKET` | 触摸事件 |
| 0x55000003 | `SS_PEN_PACKET` | 笔输入 |
| 0x55000004 | `SS_CONTROLLER_ARRIVAL_PACKET` | 手柄接入/类型 |
| 0x55000005 | `SS_CONTROLLER_TOUCH_PACKET` | 手柄触摸板 |
| 0x55000006 | `SS_CONTROLLER_MOTION_PACKET` | 陀螺仪/加速度 |
| 0x55000007 | `SS_CONTROLLER_BATTERY_PACKET` | 电量 |

> 注意 `0x0000000D` 在 Gen5 与 Gen7 语义不同（`MULTI_CONTROLLER_MAGIC` 与 `ENABLE_HAPTICS_MAGIC` 撞号），源码通过“会话版本 + 负载长度”区分，属于该协议的**历史包袱**，自研客户端时极易踩坑。

### 7.2 主机构建与分发流程

`src/input.cpp`（2640 行）主要职责：

1. **输入会话/客户端上下文**（`client_input_t`）：按 `session_id`（证书或 uniqueid）区分多个并发客户端；
2. **批处理**：`batch()` 对同一帧内的多个输入包合并（如连续鼠标移动只保留累计位移，`input.cpp:1908-2135`）；
3. **归一化**：绝对坐标按 `touch_port_t`（视口尺寸/偏移/缩放）映射到桌面坐标（`input.cpp:918-955`）；
4. **键位绑定**：`config::input.keybindings`（客户端 keycode → 平台 keycode，`config.h` `input_t`）；
5. **分发**：调用 `platf::keyboard_update/move_mouse/abs_mouse/button_mouse/scroll/gamepad_update/...`（`platform/virtualhid_input.cpp:1184-1254`）。

### 7.3 平台实现现状（2026 HEAD 的重大变化）

**统一后端：`libvirtualhid`**（`src/platform/virtualhid_input.cpp`，1254 行）

- 三平台共用：`move_mouse`（:900/:1188）、`abs_mouse`（:915/:1192）、`button_mouse`（:936/:1196）、`scroll`（:947/:1200）、`keyboard_update`（:959/:1208）、`touch_update`（:971/:1216）、`gamepad_update`（:796/:1237）、`gamepad_touch/motion/battery`；
- 手柄 profile 枚举（`virtualhid_input.cpp:52-63`）：`generic`、`x360`、`xone`、`xseries`、`ds4`、`ds5`、`switch`；
- **许可证门控**：`lvh::get_license_status().license.licensed()`（`virtualhid_input.cpp` 多处、`macos/input.cpp:29`）；无证时降级。

**回退链（官方文案，en.json:715/737）**：

> “Virtual HID Broker is optional paid software. An active license is required before Sunshine can create its gamepads or Raw Input keyboard and mouse. Without a valid license, Sunshine uses SendInput for keyboard and mouse. To use the limited ViGEmBus alternative instead, change Gamepad Backend in Input configuration. ViGEmBus has reached end of life.”

即：

| 能力 | 有证（libvirtualhid） | 无证回退 |
|---|---|---|
| 键盘/鼠标 | 虚拟 HID（Raw Input 级） | **SendInput**（会被部分反作弊/游戏忽略） |
| 手柄 | x360/xone/xseries/ds4/ds5/switch 全套 + 触摸/陀螺仪/灯效/自适应扳机 | **ViGEmBus**：仅 Xbox 360 + DualShock 4，且项目已 EOL |
| 触摸/笔 | `capabilities.supports_touchscreen / supports_pen_tablet` 决定 | 不支持 |

- Windows：`src/platform/windows/input.cpp` 里同时存在 ViGEm 客户端（`vigem_t`、`ViGEm/Client.h`）与 libvirtualhid 上下文（`virtualhid::input_context_t`），由 `should_use_virtualhid_gamepads()`（:536）决定走哪条；
- Linux：`src/platform/linux/input/virtualhid.cpp`（79 行）负责能力探测；底层依赖 `/dev/uinput` 读写权限（`misc.cpp:160` 检查；`docs/configuration.md` 明确要求）。
- macOS：`src/platform/macos/input.cpp`（70 行）**只做鼠标位置查询与能力上报**，注入全部走 libvirtualhid；`CGEventPost` 在当前 HEAD 的 Sunshine 源码中不存在（`grep` 无命中），因此“macOS 用 CGEvent 注入”是**旧版印象**，当前实现依赖 libvirtualhid 的 macOS 驱动/扩展（**待确认** 其系统扩展授权方式）。

### 7.4 输入相关的产品风险

1. **付费依赖**：libvirtualhid 是 LizardByte 的商业组件，Sunshine 只是“客户端”。EasyRemote 若复用 Sunshine，需要**单独采购/授权**，且激活由本地服务处理（Sunshine 不保存 license key，en.json:737）。
2. **回退质量差**：SendInput 在独占全屏、部分反作弊、UAC 提权窗口下失效；ViGEmBus 已 EOL，新 Windows 版本兼容性有风险。
3. **macOS 辅助功能权限**：无权限则无法注入键鼠（系统层面要求，与库无关）。
4. **Wayland 下绝对坐标**：Wayland 不允许应用随意 warp 指针，`abs_mouse` 在 Wayland 下的行为需实测（**待确认**）。

---



## 8. 音频

### 8.1 采集（平台相关）

| 平台 | 实现 | 关键点 | 证据 |
|---|---|---|---|
| Windows | **WASAPI loopback**（`IAudioClient` + `IAudioCaptureClient`） | `AUDCLNT_STREAMFLAGS_LOOPBACK \| EVENTCALLBACK \| AUTOCONVERTPCM \| SRC_DEFAULT_QUALITY`，由 Windows 统一重采样到 48kHz；支持“虚拟音频设备”路由（`config::audio.virtual_sink`）与外部混音模式 `external_audio` | `src/platform/windows/audio.cpp:396-398`、`:247-265`、`:806-835` |
| Linux | **PulseAudio**（`pa_simple` record） | `PA_SAMPLE_FLOAT32`、显式 `pa_channel_map`（5.1/7.1 重排）、`pa_buffer_attr` 控制延迟 | `src/platform/linux/audio.cpp:142-167`、`:52` |
| macOS | **CoreAudio** | 两套路径：① 进程级音频捕获 `CATapDescription`（macOS 14.4+ 的 Core Audio taps，需系统“音频录制”权限）；② 聚合设备 + IOProc（`AudioDeviceCreateIOProcID`）回退；麦克风走 `AVCaptureDevice` | `src/platform/macos/av_audio.mm:5-30`、`:121-135`、`:482-500`、`:642`；`microphone.mm` |

采集侧把音频统一成 **float32、48kHz、N 声道（2/6/8）** 的样本块，压入 `safe::queue_t<std::vector<float>>`，由 `audio::encodeThread` 消费（`src/audio.cpp:100-140`）。

### 8.2 编码：Opus multistream，CBR，低延迟

`src/audio.cpp:42-100` 定义了 6 种流配置（`MAX_STREAM_CONFIG`）：

| 索引 | 声道 | streams | coupled | 码率 | 场景 |
|---|---|---|---|---|---|
| 0 | 2 | 1 | 1 | 96 kbps | 立体声（普通） |
| 1 | 2 | 1 | 1 | 512 kbps | 立体声（高音质 `HIGH_QUALITY`） |
| 2 | 6 (5.1) | 4 | 2 | 256 kbps | 5.1 |
| 3 | 6 | 6 | 0 | 1536 kbps | 5.1 高音质（离散 6 流） |
| 4 | 8 (7.1) | 5 | 3 | 450 kbps | 7.1 |
| 5 | 8 | 8 | 0 | 2048 kbps | 7.1 高音质 |

编码参数（`audio.cpp:104-118`）：

```cpp
opus_multistream_encoder_create(48000, channels, streams, coupled, mapping,
                                OPUS_APPLICATION_RESTRICTED_LOWDELAY, nullptr);
opus_multistream_encoder_ctl(opus, OPUS_SET_BITRATE(stream.bitrate));
opus_multistream_encoder_ctl(opus, OPUS_SET_VBR(0));   // 关闭 VBR → CBR
auto frame_size = config.packetDuration * 48000 / 1000;
```

- **`RESTRICTED_LOWDELAY`**：Opus 的最低延迟模式（帧长必须很小，算法延迟最小，代价是压缩效率）；
- **VBR=0（CBR）**：避免突发码率冲击弱网；
- `packetDuration` 来自客户端 `x-nv-aqos.packetDuration`；Moonlight 端固定 `samplesPerFrame = 240`（`moonlight-qt/app/streaming/audio/audio.cpp:119`），即 **5ms 帧**；
- 每个 Opus 包最大 1400 字节（`MAX_AUDIO_PACKET_SIZE`，`stream.cpp:342`）。

### 8.3 时序与音画同步

**主机端（Sunshine）只做“打时间戳”，不做同步**：

- RTP 时间戳：`session->audio.timestamp += session->config.audio.packetDuration`（`stream.cpp:1981`）；
- 音频加密 IV 基值 `avRiKeyId` 取自 `launch_session.iv` 前 4 字节（`stream.cpp:2452`）；
- 视频每帧带“主机处理延迟”（短帧头 `frame_processing_latency`）与帧号，但**不带与音频对齐的 PTS**；
- 采集侧音频与视频是**独立线程、独立时钟**，没有任何“等待另一路”的逻辑。

**同步责任在客户端**：Moonlight 用 RTP 时间戳/到达时间合成 `presentationTimeUs`（`moonlight-common-c/src/VideoDepacketizer.c:923-935`），视频按 vsync 节奏输出；音频自由运行。详见 Moonlight 文档 §8.3。

> 结论：Sunshine 的音频链路是“低延迟直通”，**没有 A/V 同步器**。若 EasyRemote 需要严格唇音同步（例如 60fps + 蓝牙耳机），必须在客户端（或自研主机端）加时钟对齐/漂移补偿。

### 8.4 音频相关配置

| 配置 | 说明 |
|---|---|
| `audio.sink` | 指定采集的音频设备（空=默认） |
| `audio.virtual_sink` | 虚拟音频设备（用于把系统声音路由到采集端） |
| `audio.stream` | 是否串流音频 |
| `audio.install_steam_drivers` | 安装 Steam 音频驱动（历史兼容项） |
| `audio.external_audio` | Windows “仅采集”模式：外部混音器管理端点，Sunshine 不切换默认设备 |

---

## 9. 配置体系、Web UI 与 REST API

### 9.1 配置文件

- 格式：**key = value 的纯文本**（`docs/configuration.md` 通篇示例，如 `fec_percentage = 20`）；
- 默认路径（`docs/configuration.md:19-27`）：

| OS | 路径 |
|---|---|
| Linux / FreeBSD / macOS | `~/.config/sunshine` |
| Windows | `%ProgramFiles%\Sunshine\config` |
| Docker | `/config` |

- 可用第一个命令行参数覆盖：`sunshine ~/sunshine_config.conf`；
- 应用清单 `apps.json` 默认与配置文件同目录，可由配置项 `file_apps` 改写（`config.h` `stream_t.file_apps`）；
- 解析入口 `config.cpp`：`int_f`/`string_f`/`int_between_f` 等模板（如 `hevc_mode` 限制 0..3，`config.cpp:1664`），未知 key 会被忽略或告警。

### 9.2 配置项分类（按 `config.h` 结构体）

`config.h` 用若干 struct 组织配置，便于理解“哪些参数影响哪条链路”：

| 结构体 | 代表字段 | 影响 |
|---|---|---|
| `video_t` | `qp`、`hevc_mode`、`av1_mode`、`capture`、`encoder`、`adapter_name`、`output_name`、`max_bitrate`、`min_threads`、`max_stream_width/height`、`sw`、`nv`、`nv_legacy`、`qsv`、`amd`、`vt`、`vaapi`、`vk`、`dd` | 采集与编码 |
| `audio_t` | `sink`、`virtual_sink`、`stream`、`install_steam_drivers`、`external_audio` | 音频 |
| `stream_t` | `ping_timeout`、`file_apps`、`fec_percentage`、`lan_encryption_mode`、`wan_encryption_mode`、`packetsize`、`dscp_tagging` | 传输 |
| `nvhttp_t` | `origin_web_ui_allowed`、`pkey`、`cert`、`sunshine_name`、`file_state`、`external_ip` | HTTPS 面 |
| `input_t` | `keybindings`、`gamepad_driver`、`native_pen_touch` | 输入 |
| `sunshine_t` | `port`、`username`、`password`、`salt`、`address_family`、`locale` | 全局 |

### 9.3 Web UI 与 REST API

- 端口 **47990**（HTTPS），首次访问要求设置用户名/密码（`/welcome` 重定向，`confighttp.cpp:659`）；
- 认证：**HTTP Basic**，realm `Sunshine Gamestream Host`（`confighttp.cpp:617`），密码存 `sha256(password + salt)`（`confighttp.cpp:683`）；
- CSRF：非浏览器客户端（无 `Origin`/`Referer`）豁免；跨域需 `X-CSRF-Token`（`docs/api.md:5-31`）；
- 路由表（`confighttp.cpp:2581-2608`，逐条抄录）：

```
GET    /api/browse
GET    /api/apps                       POST /api/apps
DELETE /api/apps/{index}               POST /api/apps/close
GET    /api/clients/list               POST /api/clients/unpair
POST   /api/clients/unpair-all         POST /api/clients/update
GET    /api/config                     POST /api/config
GET    /api/configLocale
GET    /api/covers/{index}             POST /api/covers/upload
GET    /api/csrf-token
POST   /api/password
DELETE /api/pin                        GET  /api/pin        POST /api/pin
GET    /api/logs
POST   /api/reset-display-device-persistence
POST   /api/reset-portal-token
POST   /api/restart
GET    /api/permissions                POST /api/permissions/request
GET    /api/virtual-input/status
GET    /api/virtual-input/license      POST /api/virtual-input/license
```

> 对 EasyRemote 有用的几个：`/api/apps`（应用清单 CRUD）、`/api/clients/*`（配对管理）、`/api/pin`（远程输入 PIN）、`/api/virtual-input/*`（虚拟输入许可状态）。**没有**“启动/停止串流”的 API——串流启动只能通过 GameStream `/launch`。

### 9.4 前端形态

Web UI 为 Vue 单页应用，源码在 `src_assets/common/assets/web`，通过 `vite.config.js` 构建后嵌入二进制（`src_assets` 参与 CMake 目标）。这意味着：

- 定制 UI 需重新构建前端并重编二进制；
- 不适合作为“EasyRemote 控制台”直接复用（其信息架构是“主机本地面板”，不是“多主机云端控制台”）。

---



## 10. 许可证与合规（必须明确写出的部分）

### 10.1 Sunshine 本体：GPL-3.0-only

事实：

- `CMakeLists.txt`：`set(PROJECT_LICENSE "GPL-3.0-only")`；
- `LICENSE`：GNU GPL v3 全文（2007-06-29）；
- `docs/legal.md` 原文要点：
  > “Sunshine is licensed under the GPL-3.0 license… Sunshine can be used in commercial applications without any limitations… However… the GPL-3.0 license does not grant any rights to distribute or sell the encoders contained within Sunshine. If you plan to sell access to Sunshine as part of their distribution, you are responsible for obtaining the necessary licenses… (MPEG-LA)…”

对产品化的含义（工程视角，非法律意见）：

| 使用方式 | GPLv3 义务 | 风险等级 |
|---|---|---|
| 内部自用、不分发 | 无分发义务（可自由修改） | 低 |
| 分发**未修改**的 Sunshine 二进制（随安装包/镜像） | 需提供对应源码（可直接指向官方仓库）+ 许可证文本 + 不得附加额外限制 | 中低 |
| 分发**修改版**（改 UI、改协议、加功能）并与其构成一个作品 | **必须以 GPLv3 开源全部修改**，提供完整对应源码 | 高 |
| 把 Sunshine 源码/目标文件链接进闭源产品 | 违反 GPLv3（衍生作品需 GPL） | 极高 |
| 通过进程间/网络调用未修改的 Sunshine，自身闭源 | 通常可论证为“聚合（aggregation）”，但**边界依赖具体集成方式** | 中（需律师评估） |

补充事实与注意点：

- **Sunshine 链接了 moonlight-common-c 的源码**（`cmake/compile_definitions/common.cmake:136-142` 直接编译 `RtspParser.c`、`nanors/rs.c` 等），moonlight-common-c 亦为 GPLv3（见 Moonlight 文档 §9.1），两者兼容。
- **FFmpeg 为预编译二进制**：`cmake/dependencies/ffmpeg.cmake:22-24` 从 `LizardByte/build-deps` 的 release 下载。该构建是否启用 `--enable-gpl`（libx264/libx265 需要）**待确认**（尝试验证：读 ffmpeg.cmake 全文与 build-deps 仓库，本次未展开）。若启用 GPL 组件，则**整个二进制只能是 GPL**，与 Sunshine 自身许可证一致，不额外增加约束，但会阻止“闭源链接 FFmpeg”的方案。
- **`third-party/nvfbc`**：NVIDIA NvFBC 相关头/桩代码，其许可证**待确认**（尝试验证：`ls third-party/nvfbc`，本次未读其 LICENSE）。
- **编解码器专利**：H.264/HEVC 涉及 MPEG-LA/ACCESS 等专利池，AV1 涉及 AOMedia（通常免费）。`docs/legal.md` 明确把“分发编码器”的授权责任放在分发者身上。EasyRemote 若商业化分发，**必须单独评估专利授权**（尤其 HEVC）。

### 10.2 输入驱动：libvirtualhid 是“可选付费软件”

事实（源码 + 官方语言包）：

- `CMakeLists.txt:13`：`set(LIBVIRTUALHID_MINIMUM_VERSION "2026.914.1218.10")`，即硬性最低版本；
- `cmake/compile_definitions/common.cmake:70-72`：`CPMGetPackage(libvirtualhid)` + 链接 `libvirtualhid::libvirtualhid`；
- `src_assets/.../locale/en.json:737`：[“Virtual HID Broker is optional paid software. An active license is required before Sunshine can create its gamepads or Raw Input keyboard and mouse…”]；
- 代码里 `lvh::get_license_status().license.licensed()` 决定能力（`virtualhid_input.cpp`、`macos/input.cpp:29`）。

含义：

- **不是 GPL 代码**（否则不会要求付费许可）——它是独立商业组件，通过动态库/服务提供；
- 若 EasyRemote 分发 Sunshine，需**自行承担该商业许可**，或接受回退（SendInput + ViGEmBus）；
- ViGEmBus **已 EOL**（en.json:715），长期不可依赖；
- 自研输入层（Windows： SendInput/InterceptionDriver/HID 注入；Linux：uinput；macOS：CGEvent/IOHID）是可行替代，但**反作弊兼容性**是长期工程。

### 10.3 结论（许可证维度）

> **不能把 Sunshine 当作“可自由嵌入的 SDK”。** 它是一份 GPLv3 应用；任何“闭源 + 链接其代码”的方案都不成立。可行路径只有：接受 GPLv3（Fork 并开源）、保持进程边界（不改码、网络集成），或完全自研。

---

## 11. 结论：EasyRemote 主机端可复用边界

### 11.1 三种方案对比

| 维度 | A. Fork Sunshine（改码） | B. 独立进程 + 自研控制面 | C. 完全自研主机端 |
|---|---|---|---|
| 协议兼容 Moonlight | 天然兼容 | 天然兼容 | 需自行实现（或依赖 moonlight-common-c，同样 GPL） |
| 开发速度 | 最快 | 快（几乎零改造） | 最慢（6-12 人月起步） |
| 闭源可行性 | ❌（必须开源修改） | ✅（边界清晰时） | ✅ |
| 可控性（码控/同步/多会话） | 中（受其架构限制） | 低（只能配置） | 高 |
| 输入质量 | 依赖 libvirtualhid（付费） | 同左 | 自研（可做反作弊友好方案） |
| 许可成本 | 0（GPL）+ 输入库费用 | 0 + 输入库费用 | 0 + 输入库费用/自研 |
| 维护成本 | 跟随上游（频繁重构，如 2026 的输入层大改） | 低（升级可控） | 高（协议演进/硬件适配） |
| 适合阶段 | 验证期 / 开源版本 | MVP、早期商业化 | 规模化产品期 |

### 11.2 推荐路线（务实版）

**阶段 0（1-2 周）：协议基线**
- 用官方 Sunshine + Moonlight 跑通一条链路，Wireshark 抓 47984/48010/47998/47999/48000，核对本文 §6 的报文结构；
- 产出“协议一致性测试用例”（RTSP 方法序列、ANNOUNCE 必需字段、控制消息类型）。

**阶段 1（1-2 月）：B 方案 MVP**
- Sunshine 作为**独立子进程**随包分发（不改码），EasyRemote 自研：账号/设备管理、配对编排（调 `/api/pin`）、会话策略（分辨率/码率/HDR 下发）、日志与诊断；
- 通过 `/api/config`、`/api/apps` 做配置托管；通过 GameStream `/launch` 触发串流；
- 明确告知 GPL 合规：随包提供 Sunshine 源码获取方式与许可证文本。

**阶段 2（3-6 月）：自研主机端骨架（C 方案）**
- 采集：Windows DDUP/WGC、macOS ScreenCaptureKit、Linux KMS/Portal；
- 编码：NVENC（Windows 原生 / Linux FFmpeg）、VAAPI、VideoToolbox、软件兜底；
- 传输：**先做私有协议**（QUIC/WebRTC 数据通道 + 自研 FEC），GameStream 兼容层作为“可选后端”；
- 输入：Windows（SendInput + 可选 HID 驱动）、Linux（uinput）、macOS（CGEvent/IOHID）。

**阶段 3：体验增强（Sunshine 没有的部分）**
- 主机端码率闭环（基于 LOSS_STATS/FEC 状态）；
- A/V 同步器（音频主时钟 + 视频追赶/丢帧）；
- 多会话/多显示器独立流；
- 弱网 FEC 自适应（当前 Sunshine 固定 `fec_percentage`）。

### 11.3 直接照搬的具体风险清单

1. **GPL 传染**：任何把 `src/` 代码搬进闭源仓库的行为都构成侵权（即使“只搬一小段”）。
2. **输入依赖**：libvirtualhid 付费 + 单一供应商；ViGEmBus EOL；SendInput 在反作弊下不可用。
3. **Windows 服务化不可行（WGC）**：WGC 不能跑 Session 0（`docs/configuration.md:2430`）；DDUP 在服务下也有诸多限制（**待确认** 具体表现，需实测）。
4. **macOS 权限与签名**：屏幕录制 + 辅助功能 + 可能的系统扩展，企业部署需 MDM 预授权（**待确认**）。
5. **Linux 采集碎片化**：五种后端 × 三种内存类型，测试矩阵巨大。
6. **无码率自适应/无 AV 同步**：这两块必须自研，别指望“配置一下就有”。
7. **协议绑定 Moonlight 生态**：客户端只能是 Moonlight 或兼容实现；自研客户端要重写解码/输入/渲染。
8. **上游演进快**：本次 HEAD 相较公开 Release（v2026.914.233613）已有大量改动（输入层、WGC、Vulkan 编码、libvirtualhid），Fork 后合并成本高。

---

## 12. 待确认清单（逐条给出“我试过什么”）

| # | 待确认项 | 尝试的验证方式 | 现状 |
|---|---|---|---|
| 1 | FFmpeg 预编译是否启用 `--enable-gpl` | 读 `cmake/dependencies/ffmpeg.cmake`（仅见下载逻辑），未读 `LizardByte/build-deps` 构建脚本 | 未验证 |
| 2 | `third-party/nvfbc` 许可证 | 仅 `ls` 目录，未读 LICENSE | 未验证 |
| 3 | `hevc_mode=4/5`（4:4:4）是否可由客户端 SDP 触发 | 读 `probe_encoders`（有 4/5 分支）与 `config.cpp:1664`（限制 0..3） | 结论矛盾，未验证 |
| 4 | `bitStreamFormat` 数值到编码格式的映射 | Sunshine 只存 `monitor.videoFormat`；具体映射在 moonlight-common-c `VideoFormats.c`，本次未读 | 未验证 |
| 5 | macOS 屏幕录制/辅助功能的 TCC 条目与 MDM 预授权方法 | 读 `permissions.cpp` 结构、Web UI `/api/permissions`，未逐条读实现 | 未验证 |
| 6 | macOS libvirtualhid 的注入机制（是否需系统扩展） | `grep CGEventPost` 无命中；未读 libvirtualhid 源码（非本仓库） | 未验证 |
| 7 | 流中切换显示器（display switch）的触发入口 | 读 `capture_display_switches()`/`video_capture_groups.h`，未见 UI 入口 | 未验证 |
| 8 | 多客户端并发串流是否被支持 | 读 `control_server_t`（多 session 结构）与 `launch` 逻辑，未做并发实测 | 未验证（代码结构上像支持，但行为未测） |
| 9 | Wayland 下 `abs_mouse` 的实际行为 | 未在 Wayland 会话实测 | 未验证 |
| 10 | Windows 服务（Session 0）下 DDUP 的具体限制 | 仅见 WGC 的官方限制说明 | 未验证 |
| 11 | `SS_FRAME_FEC_STATUS` 消息 Sunshine 是否处理 | Sunshine 控制消息表（`stream.cpp:44-60`）中无对应项；未找到处理函数 | 疑似不支持 |
| 12 | 主机端是否响应客户端“降低码率”请求 | `grep` 无相关逻辑；仅日志 | 结论：不响应 |

---

## 13. 来源

### 13.1 仓库与版本

1. Sunshine 仓库：<https://github.com/LizardByte/Sunshine>
2. 本文快照 commit：<https://github.com/LizardByte/Sunshine/tree/738edb646494753fed1a4e4155389ae8e6e11fba>
3. 最近 Release（`v2026.914.233613`）：<https://github.com/LizardByte/Sunshine/releases/tag/v2026.914.233613>（经 GitHub API `https://api.github.com/repos/LizardByte/Sunshine/releases/latest` 取得）
4. 许可证：<https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/LICENSE>

### 13.2 源码文件（commit 固定）

| 主题 | 链接 |
|---|---|
| 项目定义/许可/依赖 | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/CMakeLists.txt> |
| 编译定义（moonlight-common-c、libvirtualhid） | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/cmake/compile_definitions/common.cmake> |
| FFmpeg 预编译下载 | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/cmake/dependencies/ffmpeg.cmake> |
| 编码器/探测/采集流水线 | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/video.cpp> |
| 编码器类型定义 | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/video.h> |
| NVENC 原生实现 | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/nvenc/nvenc_base.cpp> |
| NVENC 配置结构 | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/nvenc/nvenc_config.h> |
| 传输/控制/FEC | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/stream.cpp> |
| 端口偏移常量 | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/stream.h> |
| RTSP 服务 | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/rtsp.cpp> |
| HTTPS/配对/launch | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/nvhttp.cpp> |
| 加密实现 | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/crypto.cpp> |
| 音频编码 | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/audio.cpp> |
| 输入解析 | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/input.cpp> |
| 输入后端 | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/platform/virtualhid_input.cpp> |
| 配置模型 | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/config.h> |
| Web UI/REST | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/confighttp.cpp> |
| Windows 采集选择 | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/platform/windows/display_base.cpp> |
| Windows DDUP | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/platform/windows/display_vram.cpp> |
| Windows WGC | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/platform/windows/display_wgc.cpp> |
| Windows 音频 | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/platform/windows/audio.cpp> |
| Linux 采集分发 | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/platform/linux/misc.cpp> |
| Linux X11 | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/platform/linux/x11grab.cpp> |
| Linux KMS | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/platform/linux/kmsgrab.cpp> |
| Linux wlgrab | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/platform/linux/wlgrab.cpp> |
| Linux portal | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/platform/linux/portalgrab.cpp> |
| Linux VAAPI | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/platform/linux/vaapi.cpp> |
| Linux 音频 | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/platform/linux/audio.cpp> |
| macOS 显示选择 | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/platform/macos/display.mm> |
| macOS ScreenCaptureKit | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/platform/macos/sc_capture.mm> |
| macOS VideoToolbox | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/platform/macos/vt_encoder.mm> |
| macOS 音频 | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/platform/macos/av_audio.mm> |
| macOS 输入 | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/src/platform/macos/input.cpp> |

### 13.3 官方文档

| 文档 | 链接 |
|---|---|
| 配置项（`hevc_mode`/`capture`/`output_name`/`fec_percentage`） | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/docs/configuration.md> |
| REST API 与 CSRF | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/docs/api.md> |
| 法律/许可 FAQ | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/docs/legal.md> |
| 快速开始（Web UI 47990） | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/docs/getting_started.md> |
| Docker 端口 | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/DOCKER_README.md> |
| 排障（DSCP/端口） | <https://github.com/LizardByte/Sunshine/blob/738edb646494753fed1a4e4155389ae8e6e11fba/docs/troubleshooting.md> |

### 13.4 被 Sunshine 复用的外部代码

| 组件 | 说明 | 链接 |
|---|---|---|
| moonlight-common-c（Input.h / RtspParser.c / nanors） | 协议解析与 RS 编码 | <https://github.com/moonlight-stream/moonlight-common-c> |
| libvirtualhid | 虚拟输入（付费） | <https://github.com/LizardByte/libvirtualhid> |
| ViGEmBus | 手柄回退驱动（EOL） | <https://github.com/nefarius/ViGEmBus> |
| FFmpeg | 编码/色彩转换 | <https://github.com/FFmpeg/FFmpeg> |
| LizardByte/build-deps | FFmpeg 预编译 | <https://github.com/LizardByte/build-deps> |

---

## 14. 一句话总结

Sunshine 是一个**工程完成度高但许可强约束**的 GameStream 主机参考实现：协议层直接复用 moonlight-common-c，采集/编码覆盖三平台且工程细节扎实（尤其 DDUP/WGC、KMS/portal、SCK），但输入注入已外包给付费组件、无码率自适应、无 A/V 同步器，且 GPLv3 + 编解码专利使其**只能作为“开源基线/兼容性参照”而不能作为闭源产品的内核**。EasyRemote 最务实的主机端策略是“短期以独立进程集成（B）+ 中期自研协议与采集编码（C）”。

> 协议逐项兼容性核对（通道/编码/控制消息/认证）见同目录 [moonlight-analysis.md](moonlight-analysis.md) 的 §10。

---



---

## 15. 操作记录（可复现）

```bash
# 1) 克隆（浅克隆，不拉子模块，磁盘受限）
git clone --depth 1 --single-branch https://github.com/LizardByte/Sunshine.git /tmp/research/sunshine

# 2) 固定版本
cd /tmp/research/sunshine
git log -1 --format='%H %ad %s' --date=iso
# → 738edb646494753fed1a4e4155389ae8e6e11fba 2026-11-28 00:30:41 -0500

# 3) 盘点与阅读（示例）
ls -1 src; find src/platform -maxdepth 2 | sort
wc -l src/video.cpp src/stream.cpp src/rtsp.cpp src/nvhttp.cpp src/confighttp.cpp
grep -rn 'SendInput' src/            # 仅注释命中 → 输入已改走 libvirtualhid
grep -rn '/dev/uinput' src/          # 仅 misc.cpp 权限检查
ls src/video                         # No such file or directory（编码器不在独立目录）

# 4) 清理
rm -rf /tmp/research/sunshine
```

> 说明：本文所有行号均来自上述 commit；若上游后续重构，行号会漂移，请以文件内容为准。
