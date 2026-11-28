# 串流架构

> 上游文档：[总体架构](overview.md) 4.2 的 ⑦、[网络架构](network-architecture.md) 第 8 节（分片与 NACK）、[需求基线](../product/requirements.md)（非功能指标）。
> 本文覆盖：采集 → 编码 → 传输 → 解码 → 渲染的全链路、延迟预算拆分、关键帧策略、码率控制、音频路径、丢包恢复、Web 兜底与已知限制。
>
> 核实基准：2026-11-28 工作树。**当前唯一端到端可运行的是 macOS 上"ffmpeg 采集 + ffmpeg 编码 + ffmpeg 解码"的回环验证**（`er-media/tests/pipeline_e2e.rs`、`er-agent` 的 selftest/e2e）；渲染与音频采集未实现。

## 目录

- [1. 全链路](#1-全链路)
- [2. 采集](#2-采集)
- [3. 编码](#3-编码)
- [4. 传输](#4-传输)
- [5. 解码](#5-解码)
- [6. 渲染（未实现）](#6-渲染未实现)
- [7. 延迟预算](#7-延迟预算)
- [8. 关键帧策略](#8-关键帧策略)
- [9. 码率控制](#9-码率控制)
- [10. 音频路径](#10-音频路径)
- [11. 丢包恢复](#11-丢包恢复)
- [12. Web 端兜底（未实现）](#12-web-端兜底未实现)
- [13. 已知限制](#13-已知限制)
- [14. 参数速查](#14-参数速查)

---

## 1. 全链路

### 1.1 当前（macOS，库层已实现）

```
被控端                                                          主控端
┌───────────────────────┐                                  ┌───────────────────────┐
│ ffmpeg -f avfoundation │  裸 BGRA 帧                       │ ffmpeg -f h264        │
│   -capture_cursor 1    │ ─────► MacFfmpegCapture          │   -i -                │
│   -framerate N         │        (专用线程 + 读线程)          │   (专用线程 + 读线程)   │
│   -i "<dev>:none"      │                                  │                       │
│   -vf scale=W:H,       │                                  │      ▲                │
│       format=bgra      │                                  │      │ Annex-B AU     │
│   -f rawvideo -        │                                  │      │                │
└───────────────────────┘                                  └──────┴────────────────┘
            │ VideoFrame{data,pts_us,stride}                          ▲
            ▼                                                          │
┌───────────────────────┐       Annex-B access units       ┌──────────┴───────────┐
│ FfmpegEncoder          │ ──────► MediaSender.send_frame ──► │ MediaReceiver        │
│  h264_videotoolbox     │   （1164 字节/片，AEAD，不重传）    │  FrameAssembler      │
│  或 libx264            │       UDP 直连 / 中继              │  （250ms 重组超时）    │
└───────────────────────┘                                  └───────────────────────┘
```

**缺口**：图中"采集→编码"与"编码→send_frame"之间的循环没有任何应用代码驱动；"接收→解码→渲染"同样没有。库层各自可测，编排层未接线。

### 1.2 计划（macOS 原生路径）

```
SCShareableContent / SCStream（ScreenCaptureKit，macOS 12.3+）
  → CMSampleBuffer（IOSurface，零拷贝）
  → VTCompressionSession（VideoToolbox 硬编，low-latency 模式）
  → Annex-B 或 AVCC 转 Annex-B
  → MediaSender
  ...
  → VTDecompressionSession → CVPixelBuffer → Metal 纹理 → CAMetalLayer
```

该路径的收益：去掉两次管道拷贝、去掉 ffmpeg 进程调度、能拿到"帧到达时间戳"做精确延迟统计。ADR-0005 已把它列为替换计划第 1 项。

---

## 2. 采集

### 2.1 现状：ffmpeg avfoundation（仅 macOS）

启动命令（`er-media/src/capture/macos_ffmpeg.rs::build_command`）：

```
ffmpeg -hide_banner -loglevel warning -nostdin \
  -f avfoundation -capture_cursor 1 -framerate 60 \
  -i "<device_index>:none" \
  -vf "scale=1920:1080:flags=fast_bilinear,format=bgra" \
  -an -f rawvideo -pix_fmt bgra -
```

要点：

| 项 | 行为 | 为什么 |
|---|---|---|
| 设备选择 | 先 `ffmpeg -list_devices` 枚举，把 "Capture screen N" 映射到显示序号；也可用 `CaptureConfig.device_index` 覆盖 | 设备序号因机器而异，不能写死 |
| 音频 | `-i "<dev>:none"` + `-an` | **当前不采集系统音频**（第二个输入位明确给 none） |
| 缩放 | 在 ffmpeg 内做（`scale` + `format`） | 一次完成缩放与像素格式转换 |
| 光标 | `-capture_cursor 0/1` | macOS 允许绘制光标；`Capabilities.hardware_cursor` 据此上报 |
| 读取 | 读线程按 `width×height×4` 切帧，经 `SyncSender` 交采集线程 | 管道是字节流，必须自己切帧 |
| 超时 | `DEFAULT_FRAME_TIMEOUT = 10s`（可 `with_frame_timeout` 覆盖） | 屏幕休眠/权限被撤销时 `next_frame` 不能永久阻塞 |
| 失败映射 | stderr 分类 → `ER-5001`（权限）/ `ER-5002`（不可用）/ `ER-5003`（显示不存在）/ `ER-5009`（参数不支持） | UI 需要区分"去授权"与"换参数" |

### 2.2 参数校验（`CaptureConfig::validate`）

| 字段 | 允许范围 | 违反时 |
|---|---|---|
| `fps` | 1..=120 | `ER-5009` |
| `width`/`height` | 1..=7680 / 1..=4320 | `ER-5009` |
| NV12 等 4:2:0 | 宽高必须为偶数 | `ER-5009` |

### 2.3 其他平台

| 平台 | 现状 | 计划 |
|---|---|---|
| Windows | 只有 `ProbeReport` 的 gdigrab 设备探测 | DXGI Desktop Duplication（+ WinRT 选择器），失败码复用 `ER-5002` |
| Linux | 只有 x11grab 探测 | X11 XShm；Wayland 走 xdg-desktop-portal ScreenCast（PipeWire） |
| Android | 无 | MediaProjection（每次会话需用户同意） |
| iOS | 无 | 不做被控，仅实验性 ReplayKit |
| Web | 无（不能采别的设备） | getDisplayMedia（本机共享，非远控） |

### 2.4 合成源

`SyntheticSource` 生成移动渐变图案，`FrameSourceInfo.synthetic = true`。它只用于 CI/无显示环境；**任何生产路径不得使用**，能力上报时必须排除（`ProbeReport` 不包含它）。

---

## 3. 编码

### 3.1 进程适配器

`FfmpegEncoder` 拉起：

```
ffmpeg -hide_banner -loglevel warning -nostdin \
  -f rawvideo -pix_fmt bgra -s WxH -r FPS -i - \
  -an -c:v <h264_videotoolbox|libx264|…> \
  -b:v <kbps>k -g <gop> -keyint_min <gop> -sc_threshold 0 \
  -pix_fmt yuv420p \
  [libx264: -preset veryfast -tune zerolatency -x264-params repeat-headers=1:bframes=0] \
  [videotoolbox: -realtime 1] \
  -f h264 -
```

选择理由：

| 参数 | 作用 |
|---|---|
| `-g = -keyint_min = gop` 且 `-sc_threshold 0` | 关闭场景切换触发的额外 I 帧，关键帧间隔完全可预测（利于码率与恢复时间估算） |
| `repeat-headers=1` | 每个 IDR 前重复 SPS/PPS，解码器可从任意关键帧加入（也支持编码器重启后无缝续流） |
| `bframes=0` | 去掉 B 帧重排延迟（低延迟优先于压缩率） |
| `-tune zerolatency` | x264 内部关闭前瞻与 lookahead 缓冲 |
| `-realtime 1` | VideoToolbox 实时模式，牺牲压缩率换延迟 |
| `-pix_fmt yuv420p` | 兼容性最好；4:2:0 要求宽高偶数 |

### 3.2 编码器选择

`VideoCodec::preferred()` 从 `ProbeReport` 里按平台候选顺序取第一个可用者：

| 平台 | 候选顺序 |
|---|---|
| macOS | `h264_videotoolbox` → `libx264` |
| Windows | `h264_nvenc` → `h264_qsv` → `h264_amf` → `libx264` |
| Linux | `h264_vaapi` → `h264_nvenc` → `libx264` |

探测不到任何编码器时 `preferred()` 回退到 `libx264`，让 `EncoderConfig::validate` 抛出明确的 `ER-5004`（"ffmpeg does not provide the encoder …"），而不是"静默用软编"。

### 3.3 背压

`MAX_PENDING_FRAMES = 90`：已写入 stdin 但尚未确认输出的帧超过 90 时，`push_frame` 返回 `ER-5005`（而不是无限缓冲）。

90 帧的来历：≈1.5 秒 @60fps 的余量，足以吸收一次 GC/页换入的抖动，又不会把内存推到 GB 级（1080p BGRA 一帧 ≈ 8 MB，90 帧 ≈ 720 MB 输入侧——**这个上限偏高，建议后续按"字节数"而非"帧数"设限**）。

### 3.4 编码指标（`EncoderMetrics`）

`frames_in`、`frames_out`、`frames_dropped`、`bytes_in`、`bytes_out`、`keyframes`、`total_encode_us`、`last_encode_us`、`max_encode_us`、`restarts`、`elapsed_us`。

其中 `restarts` 直接对应"改码率/改分辨率导致的子进程重启次数"——诊断页应当显示它，否则用户只会看到"偶尔卡一下"。

---

## 4. 传输

### 4.1 从 access unit 到数据报

```
EncodedFrame{data(Annex-B), keyframe, pts_us}
  → MediaSender::send_frame(MediaKind::Video, data, keyframe)
      frame_id = next_frame_id++（u32 回绕）
      start_seq = next_video_seq
      分片：每片 ≤ 1164 字节（MAX_DATAGRAM 1200 − 头 20 − tag 16）
      每片：header(20B) 作为 AAD → AEAD 加密 → [header‖ciphertext]
      发送：Dest::Direct(addr) 或 Dest::Relay(client)
      next_video_seq += 片数
```

- `frame_id` 与 `seq` 是**两套编号**：前者用于重组与 NACK，后者用于重放窗口与 nonce。
- 一个 access unit 的分片数上限 `MAX_FRAGMENTS = 4096`（≈4.66 MB）；超过会 panic（`assert!` 在 `fragment_frame` 里）——生产前应改为返回 `ER-3009`。

### 4.2 抖动与缓冲

接收端**没有 jitter buffer**：`MediaReceiver` 收到完整帧就立刻上抛。乱序容忍完全依赖：

1. OS 的 socket 接收队列；
2. 重组窗口（同一 frame_id 的所有分片，250ms 超时）。

这意味着"到达即解码"，抖动的直接后果是**帧间隔不均**（画面顿挫），而不是平滑。要平滑就必须加 1–3 帧的缓冲，代价是延迟增加 16–50ms。这是产品级取舍，当前未做。

### 4.3 与可靠流的关系

视频**不走** `ReliableSender`：

- 可靠流窗口 64 段 ≈ 70 KB，1080p 一个关键帧就可能 100–300 KB，会直接堵死控制流（输入延迟飙升）；
- 视频丢一帧只需等下一个关键帧，不需要重传。

代码上二者共用 socket 但用不同 `MediaKind`，接收端按 kind 分派（`SessionRunner::on_datagram`）。

---

## 5. 解码

### 5.1 进程适配器

```
ffmpeg -hide_banner -loglevel info -nostdin \
  -f h264 -i - \
  -f rawvideo -pix_fmt <bgra|nv12> - \
  （同时用 showinfo 从 stderr 取 pts）
```

关键机制：

| 机制 | 说明 |
|---|---|
| 尺寸来源 | 从码流 SPS 解析宽高（`h264::parse_sps`），通过 Condvar 告知读线程；**不能**假设固定分辨率 |
| PTS 来源 | ffmpeg 的 `showinfo` 输出；缺失时按配置帧率合成（保证单调） |
| 分辨率变更 | 检测到新 SPS 的尺寸不同 → 自动重启子进程（`push_data` 内） |
| 手动重置 | `FfmpegDecoder::reset()` 杀进程重开，清空待处理帧与时间戳 |
| 输入要求 | 必须从 SPS/PPS 开始（即关键帧）；mid-GOP 加入无法确定尺寸 |
| 输出格式 | 默认 BGRA（与采集/编码一致，省一次转换）；支持 NV12 |

### 5.2 限制

- **只支持 H.264**：`MediaUnsupportedFormat` 会在喂入非 H.264 时报错（`parse_sps` 失败）。
- 每次重启都会丢弃在途帧，表现为"画面闪一下"。频繁重启 = 分辨率或编码参数在抖动，需要在上层去抖。

---

## 6. 渲染（未实现）

**没有任何渲染代码。** 因此"主控端看到画面"这件事目前无法完成，即便解码成功也只是一块内存。

计划（按平台）：

| 平台 | 方案 | 关键点 |
|---|---|---|
| macOS | `CVPixelBuffer` → Metal 纹理 → `CAMetalLayer`；NSView 承载 | 用 IOSurface 避免拷贝；vsync 与解码帧率解耦 |
| Windows | D3D11 纹理 + DXGI 交换链；或 Media Foundation 的 `IMFMediaEngine` | 硬解输出直接进 GPU |
| Linux | X11: XShm/Present 扩展；Wayland: `wl_shm` 或 EGL | 与采集侧对称 |
| Android | `SurfaceView` + MediaCodec 输出 Surface | 由平台通道完成，Rust 不碰 |
| iOS | `AVSampleBufferDisplayLayer` 或 Metal | 由 Swift 通道完成 |
| Web | canvas + WebCodecs（见第 12 节） | — |

渲染层必须提供三个时间戳回调：`decode_done`、`present_start`、`present_done`，否则第 7 节的延迟预算无法闭合。

---

## 7. 延迟预算

### 7.1 结构（`LatencyBudget`）

```
glass-to-glass = capture + encode + network + jitter_buffer + decode + render
control_loop   = glass-to-glass + input
dominant_stage = max(capture, encode, network, jitter_buffer, decode, render)
```

字段已在 `er-net/src/path.rs` 定义并有单测（`total_ms`/`control_loop_ms`/`dominant_stage`），但**没有任何代码填充真实值**。

### 7.2 每一段怎么测

| 段 | 起点 | 终点 | 采集方式 | 现状 |
|---|---|---|---|---|
| capture | 屏幕内容变化（不可观测）或 ffmpeg 帧时间戳 | `VideoFrame` 交给编码器 | `CaptureMetrics.latency_us`（读出时刻 − 帧时间戳） | 已实现 |
| encode | `push_frame` 调用 | 拿到 access unit | `EncoderMetrics.last_encode_us`（提交时刻 → 输出时刻） | 已实现 |
| network | 发送 `send_frame` | 接收端重组完成 | 需要两端时钟对齐；简化做法是在 `PeerMessage.Ping/Pong` 里带 `sent_us` | 未接线 |
| jitter_buffer | 重组完成 | 送解码 | 当前无缓冲 → ≈0 | 未实现（无缓冲） |
| decode | `push_data` | `DecodedFrame` | `EncoderMetrics` 复用（`total_encode_us` 口径） | 已实现（指标口径需统一命名） |
| render | `DecodedFrame` | 上屏 | 渲染层回调 | 未实现 |
| input | 主控端捕获输入 | 被控端注入完成 | `PeerMessage.Ping` 往返 + 注入耗时 | 未接线 |

### 7.3 目标值（**待实测**）

| 指标 | 目标（1080p60，同城） | 说明 |
|---|---|---|
| 端到端延迟 | ≤ 60 ms（P50），≤ 100 ms（P95） | 竞品普遍宣传 40–80ms；必须自己测，不引用宣传值 |
| 控制回路延迟 | ≤ 90 ms | 含输入回传 |
| 帧率稳定性 | ≥ 95% 的帧间隔落在 `1/fps ± 30%` | 需要 jitter buffer 才可能达标 |
| 首帧时间 | ≤ 1.5 s（含握手） | 从点"连接"到第一帧上屏 |

**这些是目标，不是现状。** 达标前不得在任何对外材料中写"低延迟 xx ms"。

### 7.4 测量方法（可复现）

1. **端到端**：被控端屏幕显示一个毫秒计时器（或高频闪烁方块），主控端用 240fps 相机拍摄两台屏幕 → 数帧差。这是唯一不依赖时钟同步的"真值"方法。
2. **分段**：在被控端/主控端各自打点（`Instant::now()`），通过 `PeerMessage.Ping/Pong` 交换，扣除网络单程（RTT/2）。
3. **回归**：把结果写进 CI 工件（macOS runner 可跑库层分段；端到端必须真机）。

---

## 8. 关键帧策略

### 8.1 当前参数

| 参数 | 值 | 位置 |
|---|---|---|
| `VideoProfile.keyframe_interval` | 120 帧 | `er-proto/src/peer.rs` 默认 |
| `VideoProfile.fps` | 60 | 同上 |
| `EncoderConfig.gop` | 60 帧（默认） | `er-media/src/encode.rs` |
| `sc_threshold` | 0（关闭场景切换 I 帧） | 编码命令 |

→ 默认配置下**每秒一个关键帧**（60fps / gop 60）；`VideoProfile` 的 120 帧是"协商值"，实际生效的是 `EncoderConfig.gop`。两者不一致，需要统一（建议以 `VideoProfile` 为准下发给编码器）。

### 8.2 什么时候必须出关键帧

| 事件 | 是否必须 | 现状 |
|---|---|---|
| 会话开始 | 是 | 编码器第一个输出通常就是 IDR；未显式保证 |
| 新观看者加入 | 是 | 未实现（Web 观看场景才会遇到） |
| 收端请求（`Feedback.request_keyframe`） | 是 | **未实现**（无人消费） |
| 路径切换/重连 | 是 | 未实现 |
| 分辨率/码率变更 | 是 | 部分（重启编码器会产生 IDR） |
| 丢包导致参考帧缺失（`missing > 3`） | 是 | 只置标志，无人处理 |

### 8.3 计划实现

```
会话层收到 Feedback.request_keyframe == true
  → 若距上次 IDR < 200ms：忽略（去抖）
  → 否则调用 Encoder::force_keyframe()（新增 trait 方法）
       - ffmpeg 适配器实现：重启子进程太贵；改用 "-force_key_frame" 做不到
         → 现实方案：通过 extra_args 预设 "-g 1" 的第二个编码器？不可行
         → 可行方案：切换为"短 GOP 模式"，即用 set_bitrate 重启并临时设 gop=1（代价一次重启）
  → 记录 metrics.keyframes++
```

**这是当前架构最尴尬的一点**：进程适配器无法在运行中强制 IDR。要么接受"重启一次"（~100–300ms 停顿），要么换成原生编码器（VideoToolbox 有 `kVTEncodeFrameOptionKey_ForceKeyFrame`）。建议在原生编码器落地前，用"缩短 GOP 到 1 秒 + 少量重启"过渡。

---

## 9. 码率控制

### 9.1 现状

| 环节 | 现状 |
|---|---|
| 目标码率来源 | `StreamConfig.bitrate_kbps`（默认 12000）/ `VideoProfile.bitrate_kbps` |
| 运行中调整 | `FfmpegEncoder::set_bitrate(kbps)`：flush → 杀进程 → 用新 `-b:v` 重开 → 新 IDR |
| 自适应 | `BitrateController` 已实现，**未接线** |
| 编码器内建 RC | x264 的 ABR、VideoToolbox 的实时码控（都只保证"平均接近目标"） |

### 9.2 改码率的代价（必须写进产品行为）

```
set_bitrate(6000) 的实际效果：
  1) 当前编码器 flush（在途帧全部输出，可能是一次突发）
  2) 子进程被 kill（丢弃其内部状态）
  3) 新进程启动（进程创建 + ffmpeg 初始化 ≈ 数十到数百 ms，待实测）
  4) 第一个输出是 IDR（体积远大于 P 帧）
```

→ 用户观感是"卡一下 + 画面短暂变糊/变清晰"。因此：

- **死区**：目标变化 < 20% 不调整；
- **最小间隔**：两次调整 ≥ 5 s；
- **不在关键帧附近调整**（避免关键帧 + 重启双重尖峰）；
- 诊断页显示 `restarts` 计数，便于定位"为什么老卡"。

### 9.3 建议的接入方式（未实现）

```
每 1s 汇总一次 Feedback：
  target = BitrateController::on_feedback(fb)
  if |target - current| / current > 0.2 and now - last_change > 5s:
      encoder.set_bitrate(target)  // 接受一次重启
```

长期方案：切原生编码器后，`VTCompressionSessionSetProperty(kVTCompressionPropertyKey_AverageBitRate)` 可在线调整，不再重启。

---

## 10. 音频路径

### 10.1 已实现（库层）

| 环节 | 实现 |
|---|---|
| 编码 | `FfmpegAudioEncoder`：AAC（`-f adts`，默认）或 Opus（`-c:a libopus -f ogg`），输入 48kHz 立体声 s16le |
| 分帧 | AAC：解析 ADTS 头，按 access unit 切；Opus：整页转发（容器自带分帧） |
| 解码 | `FfmpegAudioDecoder`：`-f aac`/`-f ogg` 输入，输出 s16le |
| 时间戳 | AAC 每 AU 1024 采样；编码器维护输入时间戳队列，缺失时按 1024 采样推算 |
| 传输 | 与视频同一条 UDP，`MediaKind::Audio`，**独立 seq 与独立 nonce 前缀** |

### 10.2 未实现

| 环节 | 缺口 |
|---|---|
| 系统音频采集 | macOS 需要 ScreenCaptureKit 的 `capturesAudio`（13+）或虚拟声卡；当前 `-i "<dev>:none"` 明确不采音频 |
| 音频播放 | 无输出设备代码（需 CoreAudio/WASAPI/ALSA/PipeWire） |
| 音画同步 | `ClientStats.av_sync_ms` 字段存在，无算法 |
| 抖动缓冲 | 无；音频对抖动比视频敏感，缺缓冲会"咔咔"声 |
| AEC/降噪 | 不做（远控场景通常不需要，但麦克风场景需要） |

### 10.3 为什么音频单独一套 nonce

音频包率远高于视频（AAC 每 21ms 一包 ≈ 48 包/秒，Opus 20ms ≈ 50 包/秒），若与视频共用一个 `PacketReceiver` 的重放窗口，两者的乱序会互相挤占 1024 位窗口。代码里通过"同密钥、前缀末字节 XOR 0x01"分离成两个独立窗口，成本只有 1 字节差异。

---

## 11. 丢包恢复

### 11.1 当前能力矩阵

| 手段 | 状态 | 效果 |
|---|---|---|
| 分片重组 + 250ms 超时 | 已实现 | 丢片 → 整帧丢弃 |
| 帧级 NACK 列表 | 已实现（生成） | 无人消费 |
| 请求关键帧 | 已实现（生成标志） | 无人消费 |
| 等自然关键帧 | 隐含 | 最坏 1 个 GOP（≈1–2s） |
| FEC | 未实现 | — |
| 重传 | 不适用于媒体（设计） | — |

### 11.2 现实表现（推断，待实测）

在 1% 随机丢包、1080p60、GOP=60 的配置下：

- 每帧约 10–20 片 → 每帧丢失概率 ≈ 10–20%；
- 丢一片即整帧丢弃 → **丢包对画面的放大效应极强**；
- 关键帧（约 100–300 KB，≈100–260 片）丢失概率接近 100% → 关键帧几乎必然残缺。

→ 结论：**当前配置在真实网络上不可用**。必须至少做以下之一：

1. 缩小分片数量（降低分辨率/码率）；
2. 实现"请求关键帧"闭环（让下一个 IDR 尽快到来）；
3. 引入 FEC（对关键帧尤其重要）；
4. 对关键帧做"分片级重传"（少量、限时）。

### 11.3 优先级建议

| 优先级 | 动作 | 理由 |
|---|---|---|
| P0 | 打通"request_keyframe → 编码器强制 IDR" | 恢复时间从 2s 降到 ~1 RTT |
| P1 | 关键帧分片重传（仅 IDR，最多 3 次） | 关键帧残缺是"花屏数秒"的根因 |
| P2 | 自适应 GOP（丢包高时缩短 GOP） | 用带宽换恢复速度 |
| P3 | FEC（XOR 或 Reed-Solomon，10–20% 冗余） | 无 RTT 恢复，但增加带宽 |

---

## 12. Web 端兜底（未实现）

浏览器拿不到 UDP，因此需要一条"TCP 语义"的媒体通道。方案对比：

| 方案 | 传输 | 解码 | 延迟 | 兼容性 | 结论 |
|---|---|---|---|---|---|
| **A. WS + WebCodecs** | `FrameKind::Video`（已定义） | `VideoDecoder` 逐帧 | 中（TCP 队头阻塞） | Chromium 好，Safari 16.4+ | **推荐先做**：复用现有帧容器，改动最小 |
| B. WS + MSE | fMP4 分片 | `MediaSource` | 高（MSE 自带缓冲，延迟 0.5–2s） | 全平台 | 兜底：WebCodecs 不可用时降级 |
| C. WebTransport + WebCodecs | HTTP/3 datagram | `VideoDecoder` | 低 | 需 HTTPS + 支持度有限 | 二期 |
| D. WebRTC | SRTP | 浏览器内置 | 低-中 | 最好 | 与自研握手/密钥重复，暂不选 |

实现要点（无论哪个方案）：

1. 码流必须是浏览器认识的封装：WebCodecs 的 `VideoDecoder` 吃 **AVCC（length-prefixed）** 或 Annex-B（`description` 可选）；H.264 需要 `avcC` 描述（SPS/PPS）。
2. 服务端或对等端需要把 Annex-B 转成 AVCC（去掉起始码、加 4 字节长度），或用 `EncodedVideoChunk` + Annex-B（Chromium 支持，但 Safari 不一定）。
3. 必须 HTTPS（secure context）。
4. 音频：`AudioDecoder` + `AudioContext`；需用户手势解锁。
5. 没有 UDP 就没有 `Feedback.rtt_us` 的真实性——Web 端的 RTT 只能来自 WS 心跳，语义不同，UI 必须标注。

**现状**：以上全部未实现；`apps/web` 只到"会话状态 + 事件日志"。

---

## 13. 已知限制

| 编号 | 限制 | 影响 | 计划 |
|---|---|---|---|
| S1 | 采集/编码/解码全部依赖 ffmpeg 子进程 | 多一次拷贝、多进程调度、改码率需重启 | 原生编码器（ADR-0005） |
| S2 | 仅 macOS 有采集实现 | 其他平台不能当被控 | Windows DXGI / Linux X11+portal |
| S3 | 仅 H.264 | 高分辨率下码率效率不足 | HEVC/AV1（能力位已留） |
| S4 | 改码率重启子进程 | 画面停顿 + 关键帧尖峰 | 原生 RC 或严格死区 |
| S5 | 无法运行时强制 IDR | 丢包恢复慢 | 原生编码器 / 短 GOP 过渡 |
| S6 | 无 jitter buffer | 帧间隔不均、顿挫 | 1–3 帧自适应缓冲 |
| S7 | 无渲染 | 主控端看不到画面 | 各平台渲染层 |
| S8 | 无音频采集/播放 | 音频承诺未兑现 | ScreenCaptureKit audio / CoreAudio |
| S9 | 无 FEC、无关键帧重传 | 真实网络下花屏 | 见 11.3 |
| S10 | `fragment_frame` 超限 panic | 超大帧导致进程崩溃 | 改为返回 `ER-3009` |
| S11 | 单帧上限 ≈4.66 MB | 4K 关键帧可能触顶 | 限制分辨率或提高 `MAX_FRAGMENTS` |
| S12 | 无 Web 观看 | Web 仅管理 | 第 12 节方案 A |

---

## 14. 参数速查

| 参数 | 值 | 位置 |
|---|---|---|
| 采集默认 | 1920×1080 / 30fps / BGRA | `CaptureConfig::default()` |
| 采集范围 | fps 1..=120；≤7680×4320 | `CaptureConfig::validate` |
| 帧超时 | 10 s | `DEFAULT_FRAME_TIMEOUT` |
| 编码默认 | 1280×720 / 30fps / 2500 kbps / gop 60 | `EncoderConfig::default()` |
| 编码范围 | fps 1..=120；码率 32..=100000 kbps；宽高偶数 | `EncoderConfig::validate` |
| 待确认帧上限 | 90 | `MAX_PENDING_FRAMES` |
| 编码器 flush 超时 | 10 s | `FLUSH_TIMEOUT` |
| 会话协商默认 | 1920×1080 / 60fps / 12000 kbps / GOP 120 | `VideoProfile::default()` |
| 单数据报 | 1200 B（有效载荷 1164） | `MAX_DATAGRAM` |
| 单帧分片上限 | 4096（≈4.66 MB） | `MAX_FRAGMENTS` |
| 重组超时 | 250 ms | `REASSEMBLY_TIMEOUT_MS` |
| 音频默认 | 128 kbps / 48 kHz / 2ch；**编解码库默认 AAC，而 `er-core::AudioConfig` 默认字符串是 `"opus"`**（两处默认不一致，接线时须统一） | `er-media::AudioConfig::default()`、`er-core::AudioConfig::default()` |
| 音频 AU 采样 | 1024（AAC） | `audio.rs` |
| 延迟预算字段 | capture/encode/network/jitter_buffer/decode/render/input | `LatencyBudget` |
