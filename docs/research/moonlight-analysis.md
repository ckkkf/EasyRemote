# Moonlight 客户端深度分析（EasyRemote 技术调研）

> 对象：
> - `moonlight-stream/moonlight-qt`（C++/Qt/SDL，客户端应用）
> - `moonlight-stream/moonlight-common-c`（C，协议/解码调度/输入引擎，被 qt 以子模块引入）
>
> 分析快照（均为 `git clone --depth 1` 后 `git log -1` 取得）：
> - moonlight-qt：`a85f933ed0bcdefd47e70719a3b8d2f98b840897`（2026-11-27，“Update moonlight-common-c”）
> - moonlight-common-c：`b618ef257573b49d779ed8bf47ff1f46deca7154`（2026-11-27，“Fix C23 const correctness warnings”）
> - **版本对齐证据**：`git ls-tree HEAD moonlight-common-c/` 在 qt 仓库中给出子模块指针
>   `160000 commit b618ef257573b49d779ed8bf47ff1f46deca7154`，与独立克隆的 common-c HEAD **完全一致**，因此本文两份源码可以互相印证。
>
> 最近 Release：moonlight-qt `v6.2.0`（2026-10-04，GitHub API 取得）。
> 标记约定：未验证结论标注 **待确认** 并给出尝试来源。

---

## 0. 快速结论

1. **Moonlight 是“瘦客户端 + 强协议引擎”的分层设计**：`moonlight-common-c` 负责 RTSP 握手、RTP 收包、FEC、丢包恢复、控制通道、输入打包、音频/视频回调调度；`moonlight-qt` 只负责 **用 FFmpeg 解码 + 用平台 API 渲染 + 收集输入事件**。想复用“客户端内核”，真正要评估的是 common-c 这层（约 7.8k 行 C）。
2. **解码链路是 FFmpeg 硬解 + 专用零拷贝渲染器**：Windows `D3D11VA`（D3D11 纹理直接进 swapchain，含跨设备 fence 同步）、Linux `VAAPI+EGL`（DMA-BUF → `EGLImage` → GL 纹理）、macOS `VideoToolbox + Metal`（`CVPixelBuffer` → `MTLTexture` via `CVMetalTextureCache`）、以及 Vulkan Video（`plvk`）。软件解码走 `swframemapper` 上传。
3. **FEC 是 Reed-Solomon（nanors）**：视频按“每帧最多 4 个 FEC block、每 block 可变分片”组织；音频固定 4 数据 + 2 奇偶（`RTPA_DATA_SHARDS=4`、`RTPA_FEC_SHARDS=2`）。丢包恢复失败会走 **“请求 IDR + 参考帧失效（RFI）+ 解码器报错恢复”** 三条路径。
4. **没有“服务端码率自适应”**：客户端只在 ANNOUNCE 里声明码率；运行期不回传“请降码率”。`BandwidthTracker` 只做统计展示。真正的弱网策略是 FEC + RFI + 丢帧 + 用户手动降码率。
5. **帧节奏由 `Pacer` 控制**：以 `AVFrame` 的 `presentationTimeUs` 为时间基准，配合 vsync 源（DXGI waitable object / Wayland presentation feedback / 通用定时器）决定“何时 renderFrame”。这是低延迟与不撕裂的关键。
6. **音频是自由运行的**：Opus 解码后直接塞 SDL 音频设备，队列 >30ms 就丢帧（`sdlaud.cpp:103`），没有与视频共享时钟。**A/V 同步靠“都很低延迟”而不是算法**（详见 §8.3）。
7. **许可证：两个仓库都是 GPLv3**（`LICENSE`/`LICENSE.txt` 均为 GPLv3 全文）。因此 **“直接把 common-c 作为闭源客户端内核”不成立**；能做的只有：GPL 开源、进程/网络隔离（但 common-c 是要被链接的库，隔离不成立）、或按协议自研。
8. **Sunshine↔Moonlight 协议兼容性核对表见 §10**（通道、编码、控制消息、认证）。

---

## 1. 研究方法

| 步骤 | 命令/做法 | 结果 |
|---|---|---|
| 克隆 qt | `git clone --depth 1 --single-branch https://github.com/moonlight-stream/moonlight-qt.git` | 7.9MB |
| 克隆 common-c | `git clone --depth 1 --single-branch https://github.com/moonlight-stream/moonlight-common-c.git` | 1.0MB |
| 版本固定 | `git log -1` | 见文首 |
| 子模块对齐 | `git ls-tree HEAD moonlight-common-c/` | 指针 = common-c HEAD |
| 结构盘点 | `find app -maxdepth 2 -type d`、`wc -l` | 见 §2 |
| 关键实现 | `grep -n` + 区间阅读 | 行号均属上述 commit |
| 无关子模块 | 未克隆 `qmdnsengine`、`SDL_GameControllerDB`（`--depth 1` 不递归） | 不影响本文结论 |
| 清理 | `rm -rf /tmp/research/moonlight-qt /tmp/research/moonlight-common-c` | 见 §13 |

> 说明：moonlight-qt 仓库里 `moonlight-common-c/` 目录只有一个 `.pro` 文件（子模块未拉取），因此 common-c 的分析全部基于独立克隆的、**同一 commit** 的仓库。

---

## 2. 架构总览

### 2.1 两个仓库的分工

```
moonlight-qt（~ 应用层）
├─ app/backend/        # 主机发现（mDNS/手动）、配对、HTTPS 客户端（nvhttp.cpp）、盒装封面、身份（证书/密钥）
├─ app/streaming/      # 会话编排（session.cpp）、视频解码（video/ffmpeg.cpp）、音频（audio/）、输入（input/）
├─ app/gui/            # Qt Quick/QML 界面
├─ app/settings/       # 串流偏好（分辨率/码率/解码器/HDR/音频…）
└─ app/streaming/video/ffmpeg-renderers/  # 平台渲染器 + Pacer

moonlight-common-c（~ 引擎层，C）
├─ RtspConnection.c / RtspParser.c / SdpGenerator.c   # 握手、SDP、加密 RTSP
├─ VideoStream.c / VideoDepacketizer.c / RtpVideoQueue.c  # RTP 接收、FEC、帧重组、解码调度
├─ AudioStream.c / RtpAudioQueue.c                     # 音频接收、FEC、抖动队列
├─ ControlStream.c                                     # 控制通道（TCP 或 ENet）、输入发送、RTT/丢包统计
├─ InputStream.c / Input.h                             # 输入包打包
├─ Connection.c / ConnectionTester.c / Platform*.c      # 端口探测、平台抽象、加密原语
└─ nanors/                                             # Reed-Solomon（GF(2^8)）编解码
```

**接口面**：common-c 对外只暴露 `Limelight.h`（1032 行）中的结构体与函数；qt 通过 `LiInitializeStreamConfiguration`、`LiStartConnection`、`LiSend*`、`LiWaitForNextVideoFrame` 等使用它。

### 2.2 回调契约（决定“能不能换实现”）

`src/Limelight.h` 定义了三组回调：

| 回调组 | 关键函数 | 何时被调用 |
|---|---|---|
| `DECODER_RENDERER_CALLBACKS`（`:294-321`） | `setup(videoFormat,w,h,redrawRate,ctx,drFlags)`、`start`、`stop`、`cleanup`、`submitDecodeUnit(PDECODE_UNIT)` | 每个完整帧（或按 pull 模式主动拉取） |
| `AUDIO_RENDERER_CALLBACKS`（`:341-377`） | `init(audioConfiguration, opusConfig, ...)`、`decodeAndPlaySample(data,len)` | 每个 Opus 包 |
| `CONNECTION_LISTENER_CALLBACKS`（`:396-511`） | `stageStarting/Complete/Failed`、`connectionStarted/Terminated`、`rumble`、`setHdrMode`、`connectionStatusUpdate`、`setMotionEventState`、`setControllerLED`… | 生命周期与主机下行事件 |

关键点：

- `submitDecodeUnit` 返回 `DR_OK` / `DR_NEED_IDR`（`:309-310`）。返回 `DR_NEED_IDR` 会让 common-c **立即请求关键帧**；
- 若设置了 `CAPABILITY_PULL_RENDERER`（`:277`），common-c 不主动推帧，改由应用调用 `LiWaitForNextVideoFrame()` / `LiPollNextVideoFrame()` 拉取，处理完必须 `LiCompleteVideoFrame()`（`:976-984`）。**moonlight-qt 就走这条路**（`ffmpeg.cpp:161` 设置 `CAPABILITY_PULL_RENDERER`）；
- `CAPABILITY_DIRECT_SUBMIT`（`:250`）：允许接收线程直接调用 `submitDecodeUnit`（不排队）。qt 未使用（因为它要 pull + pacer）。

### 2.3 线程模型（common-c 内部）

| 线程 | 创建位置 | 作用 |
|---|---|---|
| RTSP 线程（同步执行） | `LiStartConnection` 调用栈 | 完成握手、SDP、SETUP/ANNOUNCE/PLAY |
| `VideoReceive` | `VideoStream.c` | `recv` → 解密 → `RtpvAddPacket` → 触发帧完成 |
| `VideoPing` | `VideoStream.c:55-84` | 每 **500ms** 向 47998 发 ping（`X-SS-Ping-Payload`；老版本用 `"PING"`） |
| `VideoDecoder`（非 pull 模式） | `VideoStream.c` | 从队列取帧调 `submitDecodeUnit` |
| `AudioReceive` / `AudioPing` / `AudioDecoder` | `AudioStream.c` | 收包/FEC/解码 |
| `Control`（ENet 或 TCP） | `ControlStream.c` | 收发控制消息、`lossStatsThread`（50ms 上报）、`periodicPing`（100ms） |
| 渲染线程 | **qt** 的 `Pacer` | `waitToRender()` → `renderFrame()` |

> 结论：**延迟关键路径上没有“多余的线程”**：收包线程只做解密+入队，解码在 pull 模式由渲染线程驱动，避免“解码线程 → 渲染线程”的二次排队。

---

## 3. 连接建立与会话协商

### 3.1 端口（客户端视角）

```c
// src/Limelight.h:923-940
#define ML_PORT_INDEX_TCP_47984 0
#define ML_PORT_INDEX_TCP_47989 1
#define ML_PORT_INDEX_TCP_48010 2
#define ML_PORT_INDEX_UDP_47998 8
#define ML_PORT_INDEX_UDP_47999 9
#define ML_PORT_INDEX_UDP_48000 10
#define ML_PORT_INDEX_UDP_48010 11
#define ML_PORT_FLAG_TCP_47984 0x0001
...
```

- `Connection.c:365-376`：先用 **TCP 47984/47989** 解析主机（HTTPS/HTTP），`48010` 作为最后手段；
- `ConnectionTester.c:22-40`：GFE 3.22 要求 **UDP 48000 先 ping 通** 才能完成 RTSP 握手；视频测试 UDP 47998 + 48000。

### 3.2 HTTPS：主发现、配对、启动

`moonlight-qt/app/backend/nvhttp.cpp` 是 HTTPS 客户端：

- `serverinfo`：先用 **HTTP** 拉一次（未知证书），再用 **HTTPS + 固定证书** 复核（`computermanager.cpp:848-873`）；
- 配对：`NvPairingManager::pair()`（`nvpairingmanager.cpp`），4 阶段与 Sunshine 服务端对应；
- 启动：`launch` / `resume` URL **携带 `rikey`（16 字节 hex）与 `rikeyid`**（`nvhttp.cpp:227-228`）：

```cpp
"...&rikey=" + QByteArray(streamConfig->remoteInputAesKey, sizeof(...)).toHex()
       + "&rikeyid=" + QString::number(riKeyId) + ...
```

- 会话密钥由客户端生成：`RAND_bytes(m_StreamConfig.remoteInputAesKey, 16); RAND_bytes(remoteInputAesIv, 4);`（`session.cpp:701-705`）；
- 加密开关：`ENCFLG_ALL` 或 `ENCFLG_AUDIO`（`session.cpp:688-693`），定义在 `Limelight.h:33-36`。

> **重要**：密钥在 URL 查询串里，依赖 HTTPS 的传输机密性；这也是为什么“配对 + 证书固定”是安全边界。自研客户端时必须自己实现同样的密钥分发。

### 3.3 RTSP 握手顺序（客户端侧源码）

`RtspConnection.c` 中的顺序（行号为函数起始）：

1. `OPTIONS`（:535）→ 2. `DESCRIBE`（:551，要求 `application/sdp`）→ 3. `SETUP streamid=audio`（:575）→ 4. `SETUP streamid=video` → 5. `SETUP streamid=control` → 6. `ANNOUNCE`（:639，带 SDP）→ 7. `PLAY`（:618/:1320）。

握手过程中解析：

- DESCRIBE 响应里的 `x-nv-video[0].refPicInvalidation`（`RtspConnection.c:1106`）→ `ReferenceFrameInvalidationSupported`；
- `x-ss-general.encryptionSupported` / `encryptionRequested`（:1117-1120）；
- `x-nv-general.featureFlags`（:1111）；
- Opus `surround-params`（:1125 起）；
- SETUP 响应里的 `server_port`（音频 :1157-1196、视频 :1241、控制 :1285）。

**RTSP 本身也可加密**：`RtspConnection.c:125-138` 用 AES-GCM + 递增序号构造 IV，消息头 `encryptedMessage->sequenceNumber = BE32(...)`；`:259` 注释说明“ENet 下不支持 RTSP 加密，因为有特殊处理”。Sunshine 侧对应 `rtsp.cpp:131-175` 的 `encrypted_rtsp_header_t`。

### 3.4 客户端 SDP（ANNOUNCE）关键字段

`SdpGenerator.c` 生成，按“主机版本”分支（`APP_VERSION_AT_LEAST`）：

```c
// SdpGenerator.c:195-232（7.1.431+）
addAttributeString(head, "x-nv-general.featureFlags", featureFlags);   // NVFF_BASE | NVFF_RI_ENCRYPTION [| NVFF_AUDIO_ENCRYPTION]
addAttributeString(head, "x-nv-general.useReliableUdp", "13");
addAttributeString(head, "x-nv-vqos[0].fec.minRequiredFecPackets", "2");
addAttributeString(head, "x-nv-vqos[0].bllFec.enable", "0");
// 老版本分支：useReliableUdp=1、x-nv-ri.useControlChannel=1、fec.repairPercent=5（4K）/20
```

其它字段（`SdpGenerator.c:305-451`）：

| 字段 | 值/来源 |
|---|---|
| `x-ss-general.encryptionEnabled` | 由 `EncryptionFeaturesEnabled` 计算 |
| `x-ss-video[0].chromaSamplingType` | 1 表示 4:4:4 |
| `x-ss-video[0].intraRefresh` | 1 表示启用 |
| `x-nv-video[0].clientViewportWd/Ht`、`maxFPS`、`packetSize` | 来自 `STREAM_CONFIGURATION` |
| `x-nv-video[0].rateControlMode` | 固定 "4" |
| `x-nv-video[0].timeoutLengthMs` | "7000" |
| `x-nv-video[0].initialBitrateKbps` / `initialPeakBitrateKbps` | 码率相关 |
| `x-nv-vqos[0].bw.minimumBitrateKbps` / `maximumBitrateKbps` | 码率上下限 |
| `x-nv-vqos[0].fec.enable` | "1" |
| `x-nv-vqos[0].videoQualityScoreUpdateTime` | "5000" |
| `x-nv-vqos[0].qosTrafficType` / `x-nv-aqos.qosTrafficType` | 5/4（开启 DSCP 时）或 0 |
| `x-nv-video[0].videoEncoderSlicesPerFrame` | 切片数 |
| `x-nv-vqos[0].bitStreamFormat` | 编码格式位掩码 |
| `x-nv-clientSupportHevc` | 0/1 |

> 这张表就是“自研主机端必须实现的 ANNOUNCE 解析面”。Sunshine 的解析代码（`rtsp.cpp:1100-1200`）几乎逐项对应。

### 3.5 三条数据通道的加密

| 通道 | 算法 | IV/序号 | 证据 |
|---|---|---|---|
| RTSP（可选） | AES-128-GCM | 4 字节递增序号 + 12 字节 IV | `RtspConnection.c:125-138` |
| 控制 | AES-128-GCM | V2：12 字节（4 字节 LE 序号 + `'H'`/`'C'` 标记） | `ControlStream.c:27/36/688/742`（断言 `encryptedHeaderType == 0x0001/0x0002`） |
| 视频 | AES-128-GCM | 12 字节 IV + 4 字节 frameNumber，尾部 16 字节 tag | `VideoStream.c` 解密路径 + `PlatformCrypto.c` |
| 音频 | AES-128-CBC | IV 前 4 字节 = `avRiKeyId + sequenceNumber`（大端） | `AudioStream.c:81-82,186-188` |

`AudioStream.c:186-188` 原文注释：

```c
// The IV is the avkeyid (equivalent to the rikeyid) + rtp->sequenceNumber
uint32_t ivSeq = BE32(avRiKeyId + rtp->sequenceNumber);
```

---

## 4. 视频接收与解码链路

### 4.1 从 UDP 到“完整帧”

#### 4.1.1 收包线程（`VideoStream.c`）

```c
// VideoStream.c（ReceiveThreadProc 片段）
encrypted = !!(EncryptionFeaturesEnabled & SS_ENC_VIDEO);
decryptedSize = StreamConfig.packetSize + MAX_RTP_HEADER_SIZE;
minSize = sizeof(RTP_PACKET) + (encrypted ? sizeof(ENC_VIDEO_HEADER) : 0);
receiveSize = decryptedSize + (encrypted ? sizeof(ENC_VIDEO_HEADER) : 0);
bufferSize = decryptedSize + sizeof(RTPV_QUEUE_ENTRY);
setNonFatalRecvTimeoutMs(rtpSocket, UDP_RECV_POLL_TIMEOUT_MS);
```

要点：

- **缓冲区按 packetSize + 头精确分配**，避免大包截断；
- 加密时先读 `ENC_VIDEO_HEADER`（12B IV + 4B frameNumber）再解密；
- 解密后 `RtpvAddPacket()` 入队，返回值区分 `RTPF_RET_QUEUED` / 立即处理 / 丢弃；
- 对 **AppVersion 3**（GFE 3.x）还会额外连一个 TCP `FIRST_FRAME_PORT`（`VideoStream.c:363-384`）——历史兼容，Sunshine 报 7.1.431 不会走这条；
- 收包超时用 `SO_RCVTIMEO`，不支持时退回 `select()`。

#### 4.1.2 重排/FEC 队列（`RtpVideoQueue.c`）

- 初始化：`queue->currentFrameNumber = 1;`、`queue->multiFecCapable = APP_VERSION_AT_LEAST(7,1,431);`（`:20-25`）；
- 两级链表：`pendingFecBlockList`、`completedFecBlockList`（`:39-41`）；
- **快速路径**：若收到的包正好是 `nextContiguousSequenceNumber`，直接入队并前进（`:127-131`）；一旦出现乱序，关闭本帧的 fast path（`:147-150`）——这是“正常网络零开销、异常网络才重排”的设计；
- 重复包检测（`:134-147`）；
- **推测性 RFI**：收到乱序数据时记录 `lastOosFramePresentationTimestamp`，并在冷却期（`SPECULATIVE_RFI_COOLDOWN_PERIOD_US`）之后才允许再次触发，避免风暴（`:161-175`）；
- **帧级 FEC 状态上报**：一帧结束时组 `SS_FRAME_FEC_STATUS`（`:93-108`）：

```c
fecStatus.frameIndex = BE32(queue->currentFrameNumber);
fecStatus.highestReceivedSequenceNumber = BE16(...);
fecStatus.nextContiguousSequenceNumber = BE16(...);
fecStatus.missingPacketsBeforeHighestReceived = BE16(...);
fecStatus.totalDataPackets / totalParityPackets / receivedDataPackets / receivedParityPackets;
fecStatus.fecPercentage;
fecStatus.multiFecBlockIndex / multiFecBlockCount;
connectionSendFrameFecStatus(&fecStatus);
```

> 这条消息是 **Moonlight 扩展**（Sunshine 侧的控制消息表里没有对应处理，见 Sunshine 文档 §6.5/§12），主机可选择性忽略。

#### 4.1.3 帧重组（`VideoDepacketizer.c`）

- 包标志：`FLAG_SOF`（帧开始）、`FLAG_EOF`（帧结束）；`isFirstPacket(flags, fecBlockNumber)` 要求 `fecBlockNumber == 0`（`:810-816`）；
- `multiFecBlocks` 高 2 bit 存“当前 block”，次高 2 bit 存“最后 block”（`:854-855`），因此一帧最多 **4 个 FEC block**——与 Sunshine 发送端一致；
- `reassembleFrame()`（`:493-600`）把 NAL 链拼成 `DECODE_UNIT`，填充：
  - `frameNumber`、`frameType`（`FRAME_TYPE_IDR` 等）；
  - `frameHostProcessingLatency`（从短帧头读，`:994`）；
  - `receiveTimeUs`（首包到达时间）、`presentationTimeUs`、`enqueueTimeUs`（`:511-515`）；
- **IDR 等待**：`waitingForIdrFrame` 时丢弃所有 P 帧，直到拿到完整 IDR（`:785-800`）；
- **丢帧恢复**：`connectionDetectedFrameLoss(startFrameNumber, frameNumber)`（`:597`）→ 触发 RFI 或 IDR；`LiRequestIdrFrame()`（`:164/594/825/1153`）在多种失败路径被调用；
- **参考帧失效（RFI）**：当主机声明 `x-nv-video[0].refPicInvalidation`，客户端可在丢帧后仅请求“使某段参考帧失效”，而不是整帧 IDR——显著降低恢复带宽。

#### 4.1.4 时间戳

```c
// VideoDepacketizer.c:923-935
firstPacketReceiveTimeUs = receiveTimeUs;
if (!presentationTimeUs && frameIndex > 0)
    firstPacketPresentationTime = receiveTimeUs - syntheticPtsBaseUs;
else
    firstPacketPresentationTime = presentationTimeUs;
```

- 若主机没给 PTS（GameStream 的 RTP 时间戳主要用于音视频同步而非精确 PTS），客户端用 **首包到达时间** 合成 PTS；
- `presentationTimeUs` 会被 Pacer 用来决定“这一帧该在什么时候上屏”。

### 4.2 FEC：Reed-Solomon（nanors）

- 库：`nanors/`（`rs.c`、`deps/obl/oblas_lite.c` 等），GF(2^8) RS 编解码；
- 视频：**每帧 ≤4 个 FEC block，block 内 data shards 数量随帧大小变化**；奇偶比例由主机 `fec_percentage` 决定（Sunshine 默认 20%）；
- 音频：固定 `RTPA_DATA_SHARDS=4` + `RTPA_FEC_SHARDS=2`（`RtpAudioQueue.h:13-15`），`reed_solomon_new(4,2)`（`RtpAudioQueue.c:52`）；
- 恢复统计（`Limelight.h:895-921`）：

```c
typedef struct _RTP_VIDEO_STATS {
    uint32_t packetCountVideo, packetCountFec, packetCountFecRecovered,
             packetCountFecFailed, packetCountOOS, packetCountInvalid, packetCountFecInvalid;
} RTP_VIDEO_STATS;
```

- 音频 FEC 的块对齐限制：`RtpAudioQueue.c:269-270` 要求“FEC 块必须从 `RTPA_DATA_SHARDS` 的整数倍序号开始”，否则该奇偶包被丢弃——自研主机端时必须遵守这个对齐，否则音频 FEC 完全失效。

### 4.3 解码调度：push 与 pull 两种模式

| 模式 | 触发条件 | 行为 |
|---|---|---|
| push（默认） | 未设置 `CAPABILITY_PULL_RENDERER` | `VideoDecoder` 线程从队列取帧 → `submitDecodeUnit` → 应用同步解码渲染 |
| pull | 设置 `CAPABILITY_PULL_RENDERER` | common-c 不主动送帧；应用调 `LiWaitForNextVideoFrame(&handle,&unit)` 阻塞取帧，处理完 `LiCompleteVideoFrame(handle, status)` |

- moonlight-qt 使用 **pull**（`ffmpeg.cpp:161` 设置 `CAPABILITY_PULL_RENDERER`），因为渲染必须由 vsync/pacer 驱动；
- `LiWaitForNextVideoFrame` 实现于 `VideoDepacketizer.c:274`，内部用条件变量等待队列非空；
- 解码器返回 `DR_NEED_IDR` 时，common-c 会置“等待 IDR”并请求关键帧，**后续 P 帧全部丢弃**，直到 IDR 到达。

### 4.4 moonlight-qt 的解码器装配（`app/streaming/video/ffmpeg.cpp`，2239 行）

#### 4.4.1 能力协商

`getDecoderCapabilities()`（`ffmpeg.cpp:96-165`）：

1. 先取后端渲染器能力（`m_BackendRenderer->getDecoderCapabilities()`）；
2. 枚举 FFmpeg 硬解编码器（`h264_mmal`、`h264_rkmpp`、`h264_nvv4l2`、`h264_v4l2m2m`、`hevc_rkmpp`、`hevc_nvv4l2` 等），对存在者补充 `CAPABILITY_REFERENCE_FRAME_INVALIDATION_*`（`:127-142`）；
3. 若硬解可用，按切片数补 `CAPABILITY_SLICES_PER_FRAME(slices)`（`:115`）；
4. 统一追加 `CAPABILITY_PULL_RENDERER`（`:161`）。

#### 4.4.2 渲染器选择

`initializeRendererInternal()`（`:317`）与后续分支（`:366-500`）：

- 若后端已用 **Vulkan Video 解码**，强制使用 Vulkan 渲染器（`:366-376`）；
- 10bit/HDR 场景优先尝试 **DRM 直出**（`:385-395`）或 **Vulkan（PlVk）**（`:401-416`）；
- 若后端渲染器不能直接上屏，则创建一个 **frontend**（SDL 或 DRM）把帧画上去（`:443-455`）；
- 初始化失败会记录 `m_FailedRenderers`，避免重复尝试（`:319-333`）。

#### 4.4.3 解码格式映射

`:595-611`：

```cpp
case VIDEO_FORMAT_H264:        codec = AV_CODEC_ID_H264; break;
case VIDEO_FORMAT_H265:        codec = AV_CODEC_ID_HEVC; break;
case VIDEO_FORMAT_H265_MAIN10: codec = AV_CODEC_ID_HEVC; break;
case VIDEO_FORMAT_AV1_MAIN8:   codec = AV_CODEC_ID_AV1;  break;
case VIDEO_FORMAT_AV1_MAIN10:  codec = AV_CODEC_ID_AV1;  break;
```

### 4.5 各平台渲染/解码后端

| 渲染器 | 平台 | 解码 API | 关键机制（零拷贝） | 证据 |
|---|---|---|---|---|
| `D3D11VARenderer` | Windows | D3D11VA | 解码纹理直接采样到 swapchain；**跨设备时用共享 fence 同步**；可强制分离设备（`D3D11VA_FORCE_SEPARATE_DEVICES`） | `d3d11va.cpp:134-175`、`:376` |
| `DXVA2Renderer` | Windows（老） | DXVA2 | 老式 D3D9/DXVA2 路径，通常需要一次拷贝（**待确认** 精确实现） | `dxva2.cpp` |
| `EGLRenderer`（`eglvid`） | Linux/嵌入式 | VAAPI / DRM_PRIME | `EGLImage` 导入 DMA-BUF，`glEGLImageTargetTexture2DOES` **零拷贝**；NV12/P010 走双平面 | `eglvid.cpp:757-800`、`:531-533` |
| `CUDARenderer` | Linux+NVIDIA | CUDA/NVDEC | CUDA 互操作 | `cuda.cpp` |
| `VaapiRenderer` | Linux | VAAPI | VA surface 直接显示，或作为后端交给 EGL（**待确认** 具体分支） | `vaapi.cpp` |
| `VTMetalRenderer` | macOS | VideoToolbox | `CVPixelBuffer` → `CVMetalTextureCache` → `MTLTexture` **零拷贝**；支持 HDR（10bit） | `vt_metal.mm:405-436`、`:694-700` |
| `VTSampleLayerRenderer` | macOS | VideoToolbox | `AVSampleBufferDisplayLayer` 直出（应用几乎不碰像素） | `vt_avsamplelayer.mm` |
| `PlVkRenderer` | Windows/Linux/macOS | Vulkan Video | `AV_PIX_FMT_VULKAN` 零拷贝；HDR 需合成器支持 | `plvk.cpp`、`plvk_objc.mm` |
| `DrmRenderer` | Linux | DRM_PRIME | 直接扫描输出（fullscreen-only），最低延迟/HDR | `drm.cpp`；`RENDERER_ATTRIBUTE_FULLSCREEN_ONLY` |
| `SdlRenderer` | 全平台 | 软件帧 | `SDL_UpdateTexture`（经 `swframemapper` 转格式） | `sdlvid.cpp`、`swframemapper.cpp` |
| `MmalRenderer` | Raspberry Pi | MMAL | 厂商专用 | `mmal.cpp` |

渲染器属性位（`renderer.h:134-138`）：

```cpp
RENDERER_ATTRIBUTE_FULLSCREEN_ONLY 0x01
RENDERER_ATTRIBUTE_1080P_MAX       0x02
RENDERER_ATTRIBUTE_HDR_SUPPORT     0x04
RENDERER_ATTRIBUTE_NO_BUFFERING    0x08
RENDERER_ATTRIBUTE_FORCE_PACING    0x10
```

### 4.6 零拷贝矩阵（结论）

| 平台 | 零拷贝路径 | 条件 | 非零拷贝回退 |
|---|---|---|---|
| Windows | DDUP 源 → NVENC → 网络 → D3D11VA 解码 → swapchain | 同 GPU、驱动支持 | DXVA2/SDL（拷贝） |
| Linux | KMS/VAAPI 源 → VAAPI 编码 → EGLImage → GL/Vulkan 显示 | DMA-BUF 修饰符可导入（跨 GPU tiled 会失败） | SDL + swframemapper |
| macOS | SCK → VideoToolbox → CVPixelBuffer → Metal | Apple Silicon / 支持的 Intel | AVSampleBufferDisplayLayer（也是直出） |
| 任意 | 软件解码 → SDL | — | 必然拷贝 |

> 对 EasyRemote 的启示：**零拷贝不是“选个解码器”就行，而是“采集端内存类型 → 编码器 → 客户端解码器 → 渲染器”四点对齐**。这条链在任何一端断裂都会退化为拷贝，延迟 +3~10ms（经验值，**待确认**）。

---

## 5. 网络自适应、抖动与 QoS

### 5.1 码率：客户端固定，主机不协商

- 码率在会话建立时写死：`m_StreamConfig.bitrate = m_Preferences->bitrateKbps`（`session.cpp:682`）；
- 默认值随分辨率变化（`StreamingPreferences::getDefaultBitrate(...)`，`session.cpp:1712-1717`）；
- 运行期**没有**“根据 RTT/丢包调整码率”的代码路径（在 `session.cpp`/`bandwidth.cpp`/`nvhttp.cpp` 中仅见初始化与统计；**待确认**：未对 `app/` 全部源码逐行审计）；
- `BandwidthTracker`（`app/streaming/bandwidth.cpp`）只做 10s 窗口/250ms 桶的**吞吐统计**，用于 UI 展示“当前码率”，不参与决策。

### 5.2 丢包/延迟反馈

- `lossStatsThread` 每 **50ms** 上报一次（`ControlStream.c:316`），负载由 `IDX_LOSS_STATS` 定义；
- 连接状态回调阈值（`ControlStream.c:140-142`）：

```c
#define CONN_IMMEDIATE_POOR_LOSS_RATE 30   // 单周期 ≥30% 立即报“差”
#define CONN_CONSECUTIVE_POOR_LOSS_RATE 15 // 连续两周期 ≥15% 报“差”
#define CONN_OKAY_LOSS_RATE 5              // ≤5% 恢复“良好”
```

- RTT：ENet 自带 ping（`LiGetEstimatedRttInfo`），qt 在统计面板显示 “Average network latency: %u ms (variance: %u ms)”（`ffmpeg.cpp:944-945`）。

### 5.3 FEC 参数（客户端声明）

- `fec.enable=1`、`fec.minRequiredFecPackets=2`；
- 老版本主机用 `fec.repairPercent`（4K=5%、其余=20%）；新版本由主机自己的 `fec_percentage` 决定，客户端不再指定（`SdpGenerator.c:212-231`）。

### 5.4 QoS/DSCP

- 若用户开启“优化游戏流量”，客户端在 SDP 里写 `x-nv-vqos[0].qosTrafficType=5`、`x-nv-aqos.qosTrafficType=4`（`SdpGenerator.c:409-414`）；Sunshine 端据此打 DSCP（受 `stream.dscp_tagging` 控制）。
- 这需要路由器/交换机配合，家用网络收益有限（**待确认** 实际增益，未实测）。

---

## 6. 输入

### 6.1 客户端输入 API（common-c 对外）

`Limelight.h:585-864` 暴露了一组 `LiSend*`：

| 类别 | 函数 | 说明 |
|---|---|---|
| 鼠标 | `LiSendMouseMoveEvent(dx,dy)` | 相对移动 |
| 鼠标 | `LiSendMousePositionEvent(x,y,refW,refH)` | 绝对定位（主机按视口归一化） |
| 鼠标 | `LiSendMouseMoveAsMousePositionEvent(dx,dy,refW,refH)` | 把相对位移转成绝对事件（某些主机/游戏更兼容） |
| 鼠标 | `LiSendMouseButtonEvent(action,button)` | 按下/抬起 |
| 滚轮 | `LiSendScrollEvent` / `LiSendHighResScrollEvent` / `LiSendHScrollEvent` / `LiSendHighResHScrollEvent` | 垂直/水平、低/高分辨率 |
| 键盘 | `LiSendKeyboardEvent(keyCode,action,modifiers)` / `LiSendKeyboardEvent2` | 扫描码 + 修饰键 |
| 文本 | `LiSendUtf8TextEvent(text,len)` | 输入法/中文等（最多 32 字符/包） |
| 触摸/笔 | `LiSendTouchEvent`、`LiSendPenEvent` | Sunshine 扩展 |
| 手柄 | `LiSendControllerEvent`、`LiSendMultiControllerEvent`、`LiSendControllerArrivalEvent`、`LiSendControllerTouchEvent(2)`、`LiSendControllerMotionEvent`、`LiSendControllerBatteryEvent` | 多手柄、触摸板、陀螺仪、电量 |

### 6.2 包格式（Input.h）

所有输入包以 4 字节 magic + 4 字节 header 开头（`NV_INPUT_HEADER`，`Input.h:11-15`）。magic 与结构对应关系见 Sunshine 文档 §7.1 的表（同一份 `Input.h`）。几个容易踩坑的点：

- `0x0000000D` 在 Gen5 是 `MULTI_CONTROLLER_MAGIC`、在 Gen7 是 `ENABLE_HAPTICS_MAGIC`，同号不同义；
- `NV_ABS_MOUSE_MOVE_PACKET` 里带 `referenceWidth` / `referenceHeight`，主机据此把归一化坐标映射到桌面像素；
- `NV_CONTROLLER_PACKET` 与 `NV_MULTI_CONTROLLER_PACKET` 的 tail 常量（`C_TAIL_A` / `C_TAIL_B`、`MC_TAIL_A` / `MC_TAIL_B`）是协议校验字段，自研时必须逐字节对齐；
- Sunshine 扩展包统一用 0x550000xx 段（水平滚轮、触摸、笔、手柄接入/触摸/体感/电量）。

### 6.3 发送路径与时机（moonlight-qt）

- `app/streaming/input/input.cpp`（430 行）：`SdlInputHandler` 持有键鼠 grab 状态、特殊组合键（如 Ctrl+Alt+Shift+K 切换键盘抓取）、手柄列表；
- `mouse.cpp`（336 行）：
  - 相对模式：`SDL_SetWindowMouseGrab(true)` + `SDL_WINDOW_MOUSE_CAPTURE`，事件里的 `xrel` / `yrel` 直接 `LiSendMouseMoveEvent`（`mouse.cpp:177`）；
  - 绝对模式：把窗口坐标按目标分辨率换算后 `LiSendMousePositionEvent(x,y,w,h)`（`mouse.cpp:161`）；
  - 指针区域锁定（pointer region lock）只在绝对模式有意义（`mouse.cpp:287`）；
- `keyboard.cpp`（539 行）：SDL scancode 映射到 GameStream keycode、修饰键状态跟踪、文本输入（`LiSendUtf8TextEvent`）；
- `gamepad.cpp`（1070 行）：
  - `SDL_GameController` 打开设备，读取按钮/轴；
  - 轴事件批量合并：连续 `SDL_CONTROLLERAXISMOTION` 在同一帧内只发一次（`gamepad.cpp:220-268`），显著降包量；
  - 调用 `LiSendMultiControllerEvent(controllerNumber, activeGamepadMask, buttons, lt, rt, lsx, lsy, rsx, rsy)`（`gamepad.cpp:105/400/415`）；
  - 触摸板/体感/电量分别走 `LiSendControllerTouchEvent2`、`LiSendControllerMotionEvent`、`LiSendControllerBatteryEvent`。

发送时机：事件驱动，无固定节拍；只有手柄轴做了“同帧合并”。因此高回报率鼠标（1000Hz）会逐事件发送，由控制通道（ENet/TCP）承担，主机侧再做批处理（Sunshine `input.cpp` 的 `batch()`）。

### 6.4 触摸与虚拟摇杆

- `abstouch.cpp`（228 行）：把触摸点映射成“绝对鼠标 + 左键”，用于触屏点按；
- `reltouch.cpp`（175 行）：把触摸拖拽映射成“相对鼠标位移”，用于触屏模拟鼠标视角（FPS）；
- 这套映射完全在客户端做，主机无感。

### 6.5 输入链路的产品含义

| 事实 | 影响 |
|---|---|
| 输入走控制通道（ENet 可靠有序） | 丢包会重传，不会丢输入，但会增加延迟；ENet 的 RTT 直接影响操作手感 |
| 输入包不压缩、不做差分 | 高回报率鼠标/高频手柄会产生较多小包，需关注 MTU 与 Nagle（TCP 模式下） |
| 绝对/相对模式需用户选择 | 桌面操作（绝对）与 FPS（相对）体验差异大，自动切换策略是产品体验点 |
| 主机端需自己做键位绑定/坐标映射 | Sunshine 的 `config.input.keybindings` 就是为此存在 |

---

## 7. 延迟：流水线与测量

### 7.1 端到端流水线分解

```
[主机] 采集 -> 编码 -> 封包/FEC -> 网络
[网络] 传输（RTT/2 + 排队）
[客户端]
  ① recv 到达                      receiveTimeUs
  ② 解密 + FEC + 重排 + 组帧        -> enqueueTimeUs
  ③ 解码（FFmpeg + GPU）            totalDecodeTimeUs
  ④ Pacer 队列等待                  totalPacerTimeUs
  ⑤ renderFrame + 呈现              totalRenderTimeUs
  ⑥ 显示器扫描输出（vsync 延迟）
```

对应字段（`decoder.h:15-40`）：

```c
uint64_t totalReassemblyTimeUs;  // ②-①
uint64_t totalDecodeTimeUs;      // ③
uint64_t totalPacerTimeUs;       // ④
uint64_t totalRenderTimeUs;      // ⑤
uint16_t min/max/totalHostProcessingLatency;  // 主机侧采集->编码耗时（来自短帧头）
uint32_t lastRtt, lastRttVariance;            // ENet RTT
```

### 7.2 Pacer：帧节奏控制（`app/streaming/video/ffmpeg-renderers/pacer/pacer.cpp`，468 行）

- 队列上限与丢弃策略（`pacer.cpp:17-33`）：注释明确“限制排队帧数，防止 V-Sync 源或渲染器被阻塞时内存暴涨”，并指出 pacing 队列 + render 队列的总和在极端情况下也不应超过某个小常量（源码常量，未在本文硬编码数值）；
- 线程模型：
  - `vsyncThread`（`pacer.cpp:112`）：等待 vsync 源（同步或异步），把 `m_PacingQueue` 里的帧搬到待渲染队列；
  - `renderThread`（`pacer.cpp:166`）：`waitToRender()` -> 取帧 -> `renderFrame()`；
  - 主线程渲染模式：`renderOnMainThread()`（`pacer.cpp:92`）走事件回调；
- 丢帧策略（`pacer.cpp:239-271`）：维护约 500ms 的队列长度历史；只有“持续高于 1 帧”的条目全部满足时才严格丢帧，否则宽松处理，避免网络抖动导致误丢；
- vsync 源：
  - Windows：`dxvsyncsource.cpp`（DXGI 可等待对象类机制）；
  - Wayland：`waylandvsyncsource.cpp`（presentation feedback）；
  - 其它平台：定时器模拟。

这套设计的本质是：用 vsync 作为“发车时刻”，用 PTS 决定“上哪班车”。它把“网络抖动”与“显示节拍”解耦，代价是最多 1 帧的额外排队延迟。

### 7.3 可参考的延迟测量方法

方法 A：客户端内置统计（现成可用）

- 统计面板输出（`ffmpeg.cpp:930-970`）：

```
Frames dropped by your network connection: X%
Frames dropped due to network jitter: Y%
Average network latency: R ms (variance: V ms)
Average decoding time: D ms
Average frame queue delay: Q ms
Average rendering time (including monitor V-sync latency): Rr ms
```

- 另有主机处理延迟（`min/max/avgHostProcessingLatency`，单位 0.1ms，`ffmpeg.cpp:930-935`）；
- 这些数据来自 common-c 的 `DECODE_UNIT` 时间戳与 ENet RTT，不需要额外埋点。

方法 B：端到端光电测量（业界常用）

- 主机跑一个高对比度闪烁/计数器页面，客户端用高速相机（240/1000fps）同时拍两块屏，数帧差；
- 或用专用 latency tester（Arduino + 光电二极管）——待确认具体工具与误差，本次未实测。

方法 C：协议层插桩

- 在 `VideoDepacketizer` 记录首包到达时间、在 `renderFrame` 记录提交时间，两者差即“客户端内部延迟”；
- 主机侧短帧头的 `frame_processing_latency` 给出“采集->编码”耗时；
- 三段相加约等于端到端（不含显示扫描与网络单程）。

建议 EasyRemote 直接复用方法 A 的指标体系（字段含义清晰、可跨平台），再补方法 B 做验收。

### 7.4 影响延迟的关键开关（客户端）

| 开关 | 位置 | 效果 |
|---|---|---|
| `enableFramePacing` / `enableVsync` | `session.cpp` 传入 `DECODER_PARAMETERS` | 关闭 pacing 可降延迟但会撕裂/抖动 |
| 渲染器选择 | `StreamingPreferences::RendererSelection` | 直出渲染器（DRM/Vulkan/Metal）延迟最低 |
| 解码器选择（VDS_AUTO / FORCE_HARDWARE / FORCE_SOFTWARE） | `streamingpreferences.h:39-45` | 软解延迟高但兼容性好 |
| 分辨率/帧率/码率 | 偏好设置 | 直接影响编码与网络耗时 |

---

## 8. 音频与音画同步

### 8.1 接收与抖动缓冲（`AudioStream.c` + `RtpAudioQueue.c`）

- 收包线程：`RtpaAddPacket()` 返回 RTPQ_HANDLE_NOW / RTPQ_PACKET_READY / RTPQ_PACKET_CONSUMED，分别对应“立即解码”“批量出队”“包被 FEC 队列吃掉”（`AudioStream.c:335-377`）；
- 出队后放入 LinkedBlockingQueue（`queuePacketToLbq`，`AudioStream.c:142-160`），队列溢出时清空全部并重新开始（避免延迟累积）；
- 解码线程取出后调用 `AudioCallbacks.decodeAndPlaySample(...)`（`AudioStream.c:162-245`）：
  - FEC 恢复失败时传 `NULL,0`（解码器应输出静音，`AudioStream.c:165-167`）；
  - 加密时先 AES-CBC 解密（IV 规则见 §3.5）。

### 8.2 解码与播放（moonlight-qt）

- `Session::initializeAudioRenderer()`（`app/streaming/audio/audio.cpp`）：
  - 创建 `opus_multistream_decoder`（采样率/声道/流布局来自主机的 `OPUS_MULTISTREAM_CONFIGURATION`）；
  - 渲染器优先 SLAudio（Steam Link），否则 SDL（`createAudioRenderer()`，`audio.cpp:18-46`）；
- `SdlAudioRenderer::prepareForPlayback()`（`sdlaud.cpp:19-70`）：
  - `SDL_OpenAudioDevice`，期望缓冲 `SDL_max(480, samplesPerFrame*3)`（至少 10ms）；
  - 记录 `m_FrameDurationMs`、`m_FrameSize`；
- 播放回调 `Session::arDecodeAndPlaySample()`（`audio.cpp:149-215`）：
  - 丢弃窗口：`m_DropAudioEndTime` 非 0 时直接返回（用于阻塞后重新同步，`audio.cpp:160-176`）；
  - 队列背压：SDL 队列中待播样本超过 30ms 则丢弃当前包（`sdlaud.cpp:103`），超过 50ms 则等待（`sdlaud.cpp:119`）；
  - 解码后写入 SDL 队列。

### 8.3 音画同步：真相

没有共享时钟，也没有 A/V 同步算法。证据：

1. `DECODE_UNIT` 有 `presentationTimeUs`，但音频回调 `decodeAndPlaySample` 只收 `char* data, int len`，没有时间戳参数（`Limelight.h:365`）；
2. 视频由 Pacer 按 vsync/PTS 输出；音频由 SDL 设备按自己的时钟消费；
3. 唯一的“再同步”机制是：当音频渲染阻塞/重建后，设置一个“丢弃窗口”把积压样本扔掉（`audio.cpp:243-251`），让音频重新追上实时。

实际效果：在低延迟（<50ms 缓冲）下，人耳对唇音不同步的容忍度通常足够覆盖漂移（行业经验值约 ±80ms，**待确认**，本文未做听感实验）；但以下场景会出现可感知的不同步：

- 蓝牙耳机（额外 100-200ms 音频延迟）；
- 音频设备采样率与 48kHz 不整除导致的重采样漂移；
- 视频侧开启 vsync 且显示器刷新率与流帧率不整除（3:2 pulldown 类抖动）。

对 EasyRemote 的建议：若目标场景包含“云游戏 + 蓝牙音频”或“观影”，必须自研 A/V 同步：以音频为主时钟，视频按 PTS 追赶/丢帧；Sunshine/Moonlight 现成实现不提供。

---

## 9. 许可证与可复用性

### 9.1 许可证事实

| 组件 | 许可证 | 证据 |
|---|---|---|
| moonlight-qt | **GPLv3** | 仓库 `LICENSE` 为 GNU GPL v3 全文（2007-06-29） |
| moonlight-common-c | **GPLv3** | 仓库 `LICENSE.txt` 同为 GPLv3 全文 |
| FFmpeg（qt 链接） | LGPL/GPL（取决于构建配置） | 待确认：本次未读 qt 的 FFmpeg 构建脚本 |
| SDL2 | zlib | 待确认（未读 `LICENSE` 之外的第三方声明） |
| Qt | LGPLv3 / GPLv3 / 商业 | 待确认具体模块与链接方式 |
| Opus | BSD 3-Clause | 待确认（`opus` 源码未包含在本仓库） |
| nanors | 待确认 | 未读 `nanors/` 内的许可证声明 |

> 关键结论只有一条：**common-c 是 GPLv3**。它与 Sunshine 的 GPLv3 兼容，但与“闭源客户端”不兼容。

### 9.2 “能否直接作为 EasyRemote 客户端内核？”

| 方案 | 可行性 | 说明 |
|---|---|---|
| A. 直接链接 common-c + 闭源 UI | 不可行 | GPLv3 要求衍生作品整体开源；动态链接亦被 FSF 视为衍生 |
| B. Fork common-c + 自研 UI，整体开源 | 可行 | 与 Moonlight 生态一致；商业上只能卖服务/支持/云主机 |
| C. 保留 common-c 作为独立进程（如本地代理） | 边界模糊 | 进程隔离可降低“衍生”风险，但**输入/解码回调要求同进程共享帧**，工程上不现实 |
| D. 只参考协议，自研客户端引擎 | 可行 | 工作量大（握手/FEC/抖动/解码调度/输入打包），但许可干净 |
| E. 用 common-c 做内部验证工具（不分发） | 可行 | GPL 只在“分发”时触发义务，内部自用无约束 |

补充：

- 若 EasyRemote 客户端要支持 Moonlight 主机（Sunshine），**协议兼容层无法回避**；但“兼容协议”不等于“复用 GPL 代码”，可参考本文与 Sunshine 文档中的报文结构自行实现。
- 若产品选择 **GPL 开源客户端 + 商业云主机**（类似 Moonlight 生态 + GeForce NOW 的关系），则 B 方案成立，且能最大化兼容性。

### 9.3 工程可复用清单（不涉及代码复制）

| 可复用资产 | 形式 | 许可风险 |
|---|---|---|
| 协议行为（端口/方法/SDP 字段/消息类型） | 文档/抓包 | 无（协议事实） |
| FEC 参数与块结构（4 block、4+2 音频） | 参数 | 无 |
| 解码/渲染后端选型（D3D11VA/VAAPI/VT） | 架构决策 | 无 |
| Pacer 的 vsync 驱动思路 | 设计 | 无 |
| 具体源码 | 代码 | GPLv3 |

---

## 10. Sunshine ↔ Moonlight 协议兼容性核对表

> 说明：Sunshine 侧基于 `738edb6`（2026-11-28），Moonlight 侧基于 `a85f933` + `b618ef2`（2026-11-27）。
> “兼容”指双方源码中存在对应实现且字段/取值可对上；“待确认”指未能从源码完全确认或需实测。

### 10.1 通道与端口

| 项目 | Sunshine | Moonlight | 结论 | 待确认 |
|---|---|---|---|---|
| HTTPS REST | TCP 47984（`PORT_HTTPS=-5`） | TCP 47984（`ML_PORT_INDEX_TCP_47984`） | 兼容 | — |
| HTTP REST | TCP 47989（`PORT_HTTP=0`） | TCP 47989 | 兼容 | — |
| RTSP | TCP 48010（`RTSP_SETUP_PORT=21`） | TCP 48010 | 兼容 | — |
| 视频 | UDP 47998（`VIDEO_STREAM_PORT=9`） | UDP 47998 | 兼容 | — |
| 控制 | UDP 47999（`CONTROL_PORT=10`，ENet） | UDP 47999（ENet）或 TCP | 兼容（ENet 路径） | TCP 回退路径 Sunshine 是否支持：**待确认** |
| 音频 | UDP 48000（`AUDIO_STREAM_PORT=11`） | UDP 48000 | 兼容 | — |
| 端口可偏移 | `port` 基准平移 | 从 `serverinfo` 读取 `HttpsPort`/`ExternalPort`，RTSP 由 launch 返回的 `sessionUrl0` 决定 | 兼容 | 自定义端口下端口探测（48010）行为：**待确认** |

### 10.2 握手与认证

| 项目 | Sunshine | Moonlight | 结论 |
|---|---|---|---|
| serverinfo | 返回 `hostname/appversion/GfeVersion/HttpsPort/ExternalPort/...` | 解析同名 XML 字段 | 兼容 |
| 主机版本语义 | `VERSION = "7.1.431.-1"` | `APP_VERSION_AT_LEAST(7,1,431)` 决定 Gen7/Gen7Enc、useReliableUdp=13 | 兼容（默认走新路径） |
| 配对 | 4 阶段：`getservercert → clientchallenge → serverchallengeresp → clientpairingsecret`；AES-ECB + SHA-256；16B salt | 同名 4 阶段（`NvPairingManager`） | 兼容 |
| 证书信任 | 仅信任已配对且 enabled 的证书（`X509_cmp`），放行过期证书 | 首次 HTTP 取 serverinfo，随后 HTTPS + 证书 pinning | 兼容 |
| 会话密钥 | 从 `launch/resume` 的 `rikey`/`rikeyid` 读取 | 启动 URL 里生成并携带 `rikey`/`rikeyid` | 兼容 |
| 加密开关 | `x-ss-general.encryptionSupported/Requested` + `lan/wan_encryption_mode` | `ENCFLG_ALL`/`ENCFLG_AUDIO` + 解析 SDP 两个属性 | 兼容（细节见 10.4） |

### 10.3 媒体与编码

| 项目 | Sunshine | Moonlight | 结论 | 待确认 |
|---|---|---|---|---|
| 视频容器 | RTP + NV_VIDEO_PACKET + 8 字节短帧头 | 同名解析（`VideoDepacketizer`） | 兼容 | — |
| 帧类型值 | 1=P、2=IDR、4=P(intra refresh)、5=P(失效后) | 同（`VideoDepacketizer.c:953-965`） | 兼容 | — |
| 主机处理延迟 | 短帧头 `frame_processing_latency`（1/10ms） | 读入 `frameHostProcessingLatency` | 兼容（Sunshine 扩展，Moonlight 已支持） | — |
| H.264 | 全平台 | `VIDEO_FORMAT_H264` | 兼容 | — |
| HEVC 8/10bit | 受 `hevc_mode` 门控 | `VIDEO_FORMAT_H265`/`H265_MAIN10` | 兼容 | 具体硬件组合实测 |
| AV1 8/10bit | 受 `av1_mode` 门控（`av1_nvenc`/`av1_qsv`/`av1_amf`/`av1_vaapi`/`av1_vt`） | `VIDEO_FORMAT_AV1_MAIN8/10` | 兼容 | macOS `av1_vt` 硬件可用性 |
| 4:4:4 | 支持（`chromaSamplingType=1`） | Limelight.h 有 `VIDEO_FORMAT_*_444` 定义 | 待确认 | qt 是否有对应 UI/渲染路径 |
| MPEG-2 / H.263+ | Sunshine 扩展（`mpeg2_mode`/`h263p_mode`） | 主线未见解码路径 | 不兼容（可忽略） | — |
| 视频 FEC | RS，每帧 ≤4 block，`fec_percentage`（默认 20） | RtpvAddPacket + nanors，multiFec 需 7.1.431 | 兼容 | — |
| 音频编码 | Opus multistream，48kHz，CBR，LOWDELAY，`packetDuration` | 同名 `OPUS_MULTISTREAM_CONFIGURATION`；qt `samplesPerFrame=240` | 兼容 | — |
| 音频 FEC | 4 数据 + 2 奇偶（payload type 127） | `RTPA_DATA_SHARDS=4`/`RTPA_FEC_SHARDS=2` | 兼容 | — |
| HDR | `IDX_HDR_MODE` + `SS_HDR_METADATA` | `LiGetHdrMetadata` + `setHdrMode` 回调 | 兼容 | 各渲染器 HDR 实测 |

### 10.4 加密

| 通道 | Sunshine | Moonlight | 结论 |
|---|---|---|---|
| 控制 V2 | IV = 4B LE 序号 + 'H'/'C'；头类型 0x0001 | 断言 `encryptedHeaderType==0x0001`；同样 IV 规则 | 兼容 |
| 视频 | AES-128-GCM，12B IV + frameNumber + 16B tag | `ENC_VIDEO_HEADER` + 解密 | 兼容 |
| 音频 | AES-128-CBC，IV 前 4B = avRiKeyId+seq | `AudioStream.c:186-188` 同规则 | 兼容 |
| RTSP | 支持加密帧（`rtsp_cipher`） | 支持（`encryptRtspMessage`） | 待确认：实际会话是否启用（双方默认都用明文 RTSP？需抓包确认） |

### 10.5 控制消息

| 语义 | Sunshine 类型值 | Moonlight 类型值（Gen7/Gen7Enc） | 结论 |
|---|---|---|---|
| START_A | 0x0305 | 0x0305 | 兼容 |
| START_B | 0x0307 | 0x0307 | 兼容 |
| INVALIDATE_REF_FRAMES | 0x0301 | 0x0301 | 兼容 |
| LOSS_STATS | 0x0201 | 0x0201 | 兼容（Sunshine 仅日志） |
| INPUT_DATA | 0x0206 | 0x0206 | 兼容 |
| RUMBLE | 0x010b | 0x010b | 兼容 |
| TERMINATION | 0x0109 | Gen7: 0x0100；Gen7Enc: 0x0109 | 加密路径兼容；**非加密路径待确认** |
| PERIODIC_PING | 0x0200 | 未见同名项（客户端用 ENet ping / 视频 ping） | 待确认 |
| REQUEST_IDR_FRAME | 0x0302 | Gen7Enc: 0x0302 | 兼容（加密路径） |
| ENCRYPTED 标记 | 0x0001 | 见 `ControlStream.c:27/36` | 兼容 |
| HDR_MODE | 0x010e | 0x010e | 兼容（按类型值匹配） |
| RFI/触摸/笔/手柄扩展 | 0x5500-0x5504 | 0x5500_00xx 段 | 兼容（Sunshine 扩展，Moonlight 主线已有部分支持） |
| 帧级 FEC 状态 | 无 | `SS_FRAME_FEC_STATUS` | 主机忽略（不影响主流程） |

> 结论：**两边都按“类型值”分发，索引只是各自的数组下标**。真正需要对齐的是类型值表，而不是索引。

### 10.6 输入

| 项目 | 结论 |
|---|---|
| 输入包 magic/结构 | 完全一致（Sunshine 直接编译 moonlight-common-c 的 `Input.h`） |
| 输入通道 | 控制通道 `INPUT_DATA`（0x0206），GCM 加密，长度前缀 |
| 坐标归一化 | 依赖 `clientViewportWd/Ht` 与 `touch_port`；双方一致 |
| 手柄扩展（触摸/体感/电量/灯效/自适应扳机） | Sunshine 扩展消息 0x5500-0x5504；Moonlight 主线有对应 `LiSend*` |
| 主机键位绑定 | Sunshine 独有（`config.input.keybindings`），客户端无感 |

### 10.7 已知不兼容/风险点汇总

1. **TCP 控制通道**：Sunshine 只实现 ENet 服务端；若客户端发 `useReliableUdp=1`，行为待确认（代码层面没有 TCP 控制通道的监听）。
2. **TERMINATION 类型值**在非加密路径下不一致（0x0109 vs 0x0100），可能导致退出原因解析失败（不影响串流本身）。
3. **PERIODIC_PING（0x0200）** 只在 Sunshine 表中；Moonlight 用 ENet 自身的 ping 与视频/音频 ping 保活，功能上可替代。
4. **帧级 FEC 状态** 无接收方，主机侧没有“按 FEC 状态调码率”的能力。
5. **4:4:4 / MPEG-2 / H.263+** 属 Sunshine 扩展，Moonlight 主线未完整支持。
6. **码率不自适应**：两端都没有闭环，弱网只能靠 FEC + RFI + 手动设置。

---

## 11. 待确认清单（逐条给出尝试来源）

| # | 待确认项 | 尝试的验证方式 | 现状 |
|---|---|---|---|
| 1 | 非加密控制通道下 TERMINATION 类型值（0x0100 vs 0x0109）是否导致问题 | 对比 `stream.cpp:44-60` 与 `ControlStream.c:192-231` | 未实测 |
| 2 | Sunshine 是否支持 TCP 控制通道（`useReliableUdp=1`） | `grep` Sunshine `stream.cpp` 未见 TCP 控制监听 | 疑似不支持 |
| 3 | RTSP 加密在真实会话中是否启用 | 双方都有实现，但未见强制协商逻辑 | 未抓包验证 |
| 4 | `PERIODIC_PING`(0x0200) 对端是否解析 | Moonlight 表无此项 | 功能可替代，未实测 |
| 5 | 4:4:4（`chromaSamplingType=1`）在 Moonlight qt 的完整支持度 | 仅见 `Limelight.h` 的格式定义，未见 qt UI/渲染路径 | 未验证 |
| 6 | AV1 在 macOS `av1_vt` 的实际硬件可用性 | 仅见 Sunshine 编码器声明 | 未验证 |
| 7 | qt 的 FFmpeg 构建是否 GPL（影响整体许可） | 未读构建脚本 | 未验证 |
| 8 | nanors 的许可证 | 未读 `nanors/` 内声明 | 未验证 |
| 9 | 蓝牙音频下 A/V 漂移的可感知阈值 | 未实测 | 未验证 |
| 10 | Pacer 队列上限常量 | 见 `pacer.cpp:17-33` 注释，未取具体数值 | 未量化 |
| 11 | 端到端延迟典型值（各平台） | 未实测 | 未验证 |
| 12 | mDNS 发现的服务类型与 Sunshine 发布是否一致 | 未读 Sunshine `publish.cpp` 与 qt `qmdnsengine` | 未验证 |
| 13 | HDR 元数据在 SDR 显示器上的降级行为 | 未实测 | 未验证 |

---

## 附录 A：关键源文件行号索引（便于复查）

### A.1 moonlight-common-c

| 主题 | 位置 |
|---|---|
| 对外 API / 结构体 | `src/Limelight.h:44-105`（STREAM_CONFIGURATION）、`144-200`（DECODE_UNIT）、`294-321`（decoder 回调）、`341-377`（audio 回调）、`396-511`（connection 回调） |
| 端口常量 | `src/Limelight.h:923-940` |
| 编解码格式常量 | `src/Limelight.h:225-245` |
| 能力位（CAPABILITY_*） | `src/Limelight.h:250-290` |
| Pull 渲染 API | `src/Limelight.h:976-984` |
| RTSP 客户端流程 | `src/RtspConnection.c:535-660`、`1054-1372` |
| RTSP 加密 | `src/RtspConnection.c:125-138`、`957-958` |
| SDP 生成 | `src/SdpGenerator.c:130-451` |
| 视频收包 | `src/VideoStream.c:68-260`、`355-400` |
| 视频 ping | `src/VideoStream.c:55-84` |
| 帧重组 | `src/VideoDepacketizer.c:274-320`（wait/poll）、`493-600`（reassemble）、`810-1000`（包处理）、`1230-1310`（入口） |
| FEC/重排队列 | `src/RtpVideoQueue.c:20-120`、`127-180`、`93-108`（状态上报） |
| 控制通道 | `src/ControlStream.c:145-231`（消息表）、`311-360`（初始化）、`441-532`（loss/RTT/状态） |
| 音频收包 | `src/AudioStream.c:81-100`（IV/初始化）、`142-245`（队列/解码）、`335-377`（收包分发） |
| 音频 FEC | `src/RtpAudioQueue.h:13-15`、`src/RtpAudioQueue.c:52/236-280` |
| 输入 | `src/Input.h:9-200`、`src/InputStream.c` |
| 连接/端口 | `src/Connection.c:278-380`、`src/ConnectionTester.c:5-73` |
| 加密原语 | `src/PlatformCrypto.c` |

### A.2 moonlight-qt

| 主题 | 位置 |
|---|---|
| 解码器总入口 | `app/streaming/video/ffmpeg.cpp:96-165`（能力）、`317-500`（渲染器选择）、`595-611`（codec 映射）、`721-723`（Pacer 初始化）、`775-790`（统计收集）、`930-975`（统计输出）、`2057-2058`（提交帧） |
| 渲染器接口 | `app/streaming/video/ffmpeg-renderers/renderer.h:134-360` |
| D3D11VA | `ffmpeg-renderers/d3d11va.cpp:134-175`（共享 fence）、`249-380`（设备创建） |
| EGL/GL | `ffmpeg-renderers/eglvid.cpp:531-533`、`757-800` |
| VideoToolbox Metal | `ffmpeg-renderers/vt_metal.mm:405-436`、`694-700` |
| DRM | `ffmpeg-renderers/drm.cpp` |
| Vulkan | `ffmpeg-renderers/plvk.cpp`、`plvk_objc.mm` |
| SDL 渲染 | `ffmpeg-renderers/sdlvid.cpp`、`swframemapper.cpp` |
| Pacer | `ffmpeg-renderers/pacer/pacer.cpp:17-33`、`92-271`；`dxvsyncsource.cpp`、`waylandvsyncsource.cpp` |
| 视频统计结构 | `app/streaming/video/decoder.h:15-40` |
| 输入 | `app/streaming/input/input.cpp`、`mouse.cpp:161-330`、`keyboard.cpp`、`gamepad.cpp:105-420`、`abstouch.cpp`、`reltouch.cpp` |
| 音频 | `app/streaming/audio/audio.cpp:18-215`、`renderers/sdlaud.cpp:19-130` |
| 会话编排 | `app/streaming/session.cpp:682-731`（配置）、`1185-1191`（音频回退）、`1671-1717`（包大小/码率） |
| HTTPS/配对 | `app/backend/nvhttp.cpp:227-245/496`、`nvpairingmanager.cpp`、`computermanager.cpp:848-873` |
| 偏好设置 | `app/settings/streamingpreferences.h:39-56` |
| 带宽统计 | `app/streaming/bandwidth.cpp` |

---

## 附录 B：客户端能力矩阵（按平台，源码声明）

| 能力 | Windows | Linux | macOS | 证据 |
|---|---|---|---|---|
| 硬解 | D3D11VA / DXVA2 / Vulkan Video | VAAPI / CUDA / VDPAU / DRM | VideoToolbox | `ffmpeg.cpp:13-50` |
| 零拷贝渲染 | D3D11 共享纹理 + fence | EGLImage（DMA-BUF） | CVMetalTextureCache | 见 §4.5 |
| HDR | 渲染器属性 `HDR_SUPPORT` | DRM/Vulkan | Metal/SampleLayer | `renderer.h:137` |
| 直出（无窗口合成） | 否 | DRM（fullscreen-only） | AVSampleBufferDisplayLayer | `renderer.h:134` |
| 触摸映射 | 是（abstouch/reltouch） | 是 | 是 | 见 §6.4 |
| 手柄体感/触摸 | 视 SDL 支持 | 视 SDL 支持 | 视 SDL 支持 | `gamepad.cpp` |
| 音频后端 | SDL | SDL / SLAudio | SDL | `audio.cpp:18-46` |

---

## 附录 C：EasyRemote 客户端自研 checklist

> 目的：若不走 GPL 复用路线，这张表可作为“兼容 Moonlight/Sunshine 的客户端”实现清单。每条都对应本文已核实的源码行为。

### C.1 协议与连接

- [ ] HTTPS：`/serverinfo` 解析（含 `appversion`、`HttpsPort`、`ExternalPort`、`MaxLumaPixelsHEVC`、`ServerCodecModeSupport`）
- [ ] 证书固定：首次 HTTP 取证书 → 后续 HTTPS 校验指纹
- [ ] 4 阶段配对：`getservercert → clientchallenge → serverchallengeresp → clientpairingsecret`（AES-ECB + SHA-256）
- [ ] `/launch` 与 `/resume`：携带 `rikey`（16B hex）、`rikeyid`（uint32）、`uniqueid`
- [ ] RTSP：`OPTIONS → DESCRIBE → SETUP(audio/video/control) → ANNOUNCE → PLAY`
- [ ] 解析 DESCRIBE：`x-ss-general.encryptionSupported/Requested`、`x-nv-video[0].refPicInvalidation`、`surround-params`
- [ ] 生成 ANNOUNCE：至少覆盖 Sunshine `rtsp.cpp:1100-1200` 的全部 `args.at(...)` 字段（缺一即 400）
- [ ] 会话保活：RTSP `Session: DEADBEEFCAFE;timeout=90`；视频/音频 ping（`X-SS-Ping-Payload`，500ms）
- [ ] 控制通道：ENet 可靠 UDP（`useReliableUdp=13`），`X-SS-Connect-Data` 绑定会话

### C.2 媒体接收

- [ ] RTP 解析：序号/时间戳/SSRC；视频包内嵌 `NV_VIDEO_PACKET`
- [ ] 短帧头 8 字节：`headerType=0x01`、`frame_processing_latency`、`frameType`
- [ ] FEC：RS(n,k) 解码（nanors 或自研），每帧 ≤4 block，block 内分片数自适应
- [ ] 重排窗口与 fast path；OOS/重复包统计
- [ ] 帧重组：SOF/EOF、`multiFecBlocks` 高/低位
- [ ] 丢包恢复：RFI（`INVALIDATE_REF_FRAMES`）优先，失败再 `REQUEST_IDR_FRAME`
- [ ] 音频 FEC：4 数据 + 2 奇偶，块必须对齐到 4 的倍数序号
- [ ] 解密：视频 GCM（12B IV + frameNumber + tag）、音频 CBC（avRiKeyId+seq）、控制 GCM V2

### C.3 解码与渲染

- [ ] 硬解选择：D3D11VA（Win）/ VAAPI（Linux）/ VideoToolbox（macOS）/ Vulkan Video（可选）
- [ ] 零拷贝：D3D11 共享纹理 + fence；EGLImage（DMA-BUF）；CVMetalTextureCache
- [ ] 软件回退：`sws_scale`/swframemapper → SDL 纹理
- [ ] HDR：`IDX_HDR_MODE`/`SS_HDR_METADATA` 解析 → 渲染器 HDR 模式
- [ ] 帧节奏：vsync 源（DXGI waitable / Wayland presentation / 定时器）+ PTS 排队 + 有界丢帧
- [ ] 首帧快速呈现（不等 vsync 的“立即出图”路径）

### C.4 输入

- [ ] 输入包打包：magic + header（逐字节对齐 `Input.h`）
- [ ] 键鼠：相对/绝对模式、修饰键、文本输入（UTF-8）
- [ ] 手柄：多手柄 mask、轴合并、触摸板/体感/电量（可选）
- [ ] 触摸：`abstouch`（点按）/ `reltouch`（视角）两种映射
- [ ] 输入加密：`INPUT_DATA` 外层 GCM + 内层 legacy IV 规则

### C.5 音频

- [ ] Opus multistream 解码（2/5.1/7.1 布局，48kHz）
- [ ] 输出设备：共享模式、低延迟缓冲（10~30ms）
- [ ] 队列背压：>30ms 丢包、>50ms 等待
- [ ] 丢包/静音处理：解码失败输出静音而非断流

### C.6 质量与可观测性

- [ ] 统计：收帧/解码/渲染 FPS、码率、丢包率、FEC 恢复率、RTT、主机处理延迟
- [ ] 断线重连：`/resume` 复用会话（避免重新启动应用）
- [ ] 日志分级与脱敏（密钥/证书不入日志）

---

## 附录 D：抓包与联调核对清单

### D.1 Wireshark 过滤表达式

```text
# HTTPS（serverinfo/pair/launch）
tcp.port == 47984 || tcp.port == 47989

# RTSP
tcp.port == 48010

# 视频/音频/控制
udp.port == 47998 || udp.port == 48000 || udp.port == 47999

# 只看 RTSP 方法
rtsp
```

### D.2 关键断言（联调时逐条核对）

| # | 断言 | 依据 |
|---|---|---|
| 1 | DESCRIBE 响应含 `a=x-ss-general.encryptionSupported` | `Sunshine rtsp.cpp:900-911` |
| 2 | SETUP 响应 `Transport` 只含 `server_port` | `Sunshine rtsp.cpp:1007-1010` |
| 3 | control 流 SETUP 带 `X-SS-Connect-Data` | `Sunshine rtsp.cpp:1014-1020` |
| 4 | ANNOUNCE 含 `x-nv-general.useReliableUdp=13` | `Moonlight SdpGenerator.c:206` |
| 5 | 控制通道首个包为 `START_A(0x0305)` | `Sunshine stream.cpp:44-60` |
| 6 | 视频首帧 `frameType=2`（IDR） | `Sunshine stream.cpp:113-120` |
| 7 | 音频 RTP payload type 97（数据）/127（FEC） | `Sunshine stream.cpp:1947/2411-2418` |
| 8 | 视频 FEC 块数 ≤4 | `Sunshine stream.cpp:1695` |
| 9 | 丢包后出现 `REQUEST_IDR_FRAME(0x0302)` 或 `INVALIDATE_REF_FRAMES(0x0301)` | `ControlStream.c:145-156` |
| 10 | 会话结束前有 `TERMINATION`（0x0109 或 0x0100） | 见 §10.5 待确认项 |

### D.3 联调顺序建议

1. 先只跑 HTTPS：确认 serverinfo/配对/launch 三段；
2. 再跑 RTSP：确认 5 个方法全部 200；
3. 再抓视频单通道：确认 RTP 序号连续、帧头正确；
4. 再加音频：确认 4+2 FEC 对齐；
5. 最后加控制通道：确认 ENet 握手与输入包能被主机执行；
6. 注入 1%/5%/10% 丢包（`tc netem` / `clumsy`），观察 RFI/IDR 恢复时间与画面停顿。

---

## 附录 E：渲染器回退决策（按源码分支归纳）

| 平台 | 首选 | 条件 | 回退顺序 |
|---|---|---|---|
| Windows | D3D11VA | D3D11 设备可用、非老 Intel FL11.1 以下（`d3d11va.cpp:328-334` 会主动避开） | DXVA2 → SDL（软件） |
| Windows/Linux/macOS | Vulkan（PlVk） | 使用 Vulkan Video 解码，或需要 HDR 且合成器支持 | EGL/D3D11VA → SDL |
| Linux | DRM 直出 | 10bit/HDR 且 fullscreen | EGL/VAAPI → SDL |
| Linux | VAAPI+EGL | DMA-BUF 可导入 | VAAPI 直接显示 → SDL |
| macOS | VTMetal | VideoToolbox + Metal 可用 | AVSampleBufferDisplayLayer → SDL |
| 通用 | SDL | 其它都失败或强制软解 | （终点） |

> 归纳自 `ffmpeg.cpp:366-500` 的分支与各渲染器的 `getRendererAttributes()`；具体优先级还受用户偏好（`RendererSelection`）影响。

---

## 12. 来源

### 12.1 仓库与版本

1. moonlight-qt：<https://github.com/moonlight-stream/moonlight-qt>
2. qt 快照 commit：<https://github.com/moonlight-stream/moonlight-qt/tree/a85f933ed0bcdefd47e70719a3b8d2f98b840897>
3. moonlight-common-c：<https://github.com/moonlight-stream/moonlight-common-c>
4. common-c 快照 commit：<https://github.com/moonlight-stream/moonlight-common-c/tree/b618ef257573b49d779ed8bf47ff1f46deca7154>
5. 子模块指针（证据）：<https://github.com/moonlight-stream/moonlight-qt/blob/a85f933ed0bcdefd47e70719a3b8d2f98b840897/.gitmodules>
6. 最近 Release（v6.2.0）：<https://github.com/moonlight-stream/moonlight-qt/releases/tag/v6.2.0>（GitHub API：<https://api.github.com/repos/moonlight-stream/moonlight-qt/releases/latest>）
7. qt 许可证：<https://github.com/moonlight-stream/moonlight-qt/blob/a85f933ed0bcdefd47e70719a3b8d2f98b840897/LICENSE>
8. common-c 许可证：<https://github.com/moonlight-stream/moonlight-common-c/blob/b618ef257573b49d779ed8bf47ff1f46deca7154/LICENSE.txt>

### 12.2 moonlight-common-c 源码

| 文件 | 链接 |
|---|---|
| Limelight.h（API/常量） | <https://github.com/moonlight-stream/moonlight-common-c/blob/b618ef257573b49d779ed8bf47ff1f46deca7154/src/Limelight.h> |
| RtspConnection.c | <https://github.com/moonlight-stream/moonlight-common-c/blob/b618ef257573b49d779ed8bf47ff1f46deca7154/src/RtspConnection.c> |
| SdpGenerator.c | <https://github.com/moonlight-stream/moonlight-common-c/blob/b618ef257573b49d779ed8bf47ff1f46deca7154/src/SdpGenerator.c> |
| VideoStream.c | <https://github.com/moonlight-stream/moonlight-common-c/blob/b618ef257573b49d779ed8bf47ff1f46deca7154/src/VideoStream.c> |
| VideoDepacketizer.c | <https://github.com/moonlight-stream/moonlight-common-c/blob/b618ef257573b49d779ed8bf47ff1f46deca7154/src/VideoDepacketizer.c> |
| RtpVideoQueue.c | <https://github.com/moonlight-stream/moonlight-common-c/blob/b618ef257573b49d779ed8bf47ff1f46deca7154/src/RtpVideoQueue.c> |
| ControlStream.c | <https://github.com/moonlight-stream/moonlight-common-c/blob/b618ef257573b49d779ed8bf47ff1f46deca7154/src/ControlStream.c> |
| AudioStream.c | <https://github.com/moonlight-stream/moonlight-common-c/blob/b618ef257573b49d779ed8bf47ff1f46deca7154/src/AudioStream.c> |
| RtpAudioQueue.c | <https://github.com/moonlight-stream/moonlight-common-c/blob/b618ef257573b49d779ed8bf47ff1f46deca7154/src/RtpAudioQueue.c> |
| Connection.c | <https://github.com/moonlight-stream/moonlight-common-c/blob/b618ef257573b49d779ed8bf47ff1f46deca7154/src/Connection.c> |
| ConnectionTester.c | <https://github.com/moonlight-stream/moonlight-common-c/blob/b618ef257573b49d779ed8bf47ff1f46deca7154/src/ConnectionTester.c> |
| InputStream.c | <https://github.com/moonlight-stream/moonlight-common-c/blob/b618ef257573b49d779ed8bf47ff1f46deca7154/src/InputStream.c> |
| Input.h | <https://github.com/moonlight-stream/moonlight-common-c/blob/b618ef257573b49d779ed8bf47ff1f46deca7154/src/Input.h> |
| nanors | <https://github.com/moonlight-stream/moonlight-common-c/tree/b618ef257573b49d779ed8bf47ff1f46deca7154/nanors> |

### 12.3 moonlight-qt 源码

| 文件 | 链接 |
|---|---|
| ffmpeg.cpp | <https://github.com/moonlight-stream/moonlight-qt/blob/a85f933ed0bcdefd47e70719a3b8d2f98b840897/app/streaming/video/ffmpeg.cpp> |
| decoder.h | <https://github.com/moonlight-stream/moonlight-qt/blob/a85f933ed0bcdefd47e70719a3b8d2f98b840897/app/streaming/video/decoder.h> |
| renderer.h | <https://github.com/moonlight-stream/moonlight-qt/blob/a85f933ed0bcdefd47e70719a3b8d2f98b840897/app/streaming/video/ffmpeg-renderers/renderer.h> |
| d3d11va.cpp | <https://github.com/moonlight-stream/moonlight-qt/blob/a85f933ed0bcdefd47e70719a3b8d2f98b840897/app/streaming/video/ffmpeg-renderers/d3d11va.cpp> |
| eglvid.cpp | <https://github.com/moonlight-stream/moonlight-qt/blob/a85f933ed0bcdefd47e70719a3b8d2f98b840897/app/streaming/video/ffmpeg-renderers/eglvid.cpp> |
| vt_metal.mm | <https://github.com/moonlight-stream/moonlight-qt/blob/a85f933ed0bcdefd47e70719a3b8d2f98b840897/app/streaming/video/ffmpeg-renderers/vt_metal.mm> |
| pacer.cpp | <https://github.com/moonlight-stream/moonlight-qt/blob/a85f933ed0bcdefd47e70719a3b8d2f98b840897/app/streaming/video/ffmpeg-renderers/pacer/pacer.cpp> |
| mouse.cpp | <https://github.com/moonlight-stream/moonlight-qt/blob/a85f933ed0bcdefd47e70719a3b8d2f98b840897/app/streaming/input/mouse.cpp> |
| gamepad.cpp | <https://github.com/moonlight-stream/moonlight-qt/blob/a85f933ed0bcdefd47e70719a3b8d2f98b840897/app/streaming/input/gamepad.cpp> |
| keyboard.cpp | <https://github.com/moonlight-stream/moonlight-qt/blob/a85f933ed0bcdefd47e70719a3b8d2f98b840897/app/streaming/input/keyboard.cpp> |
| input.cpp | <https://github.com/moonlight-stream/moonlight-qt/blob/a85f933ed0bcdefd47e70719a3b8d2f98b840897/app/streaming/input/input.cpp> |
| audio.cpp | <https://github.com/moonlight-stream/moonlight-qt/blob/a85f933ed0bcdefd47e70719a3b8d2f98b840897/app/streaming/audio/audio.cpp> |
| sdlaud.cpp | <https://github.com/moonlight-stream/moonlight-qt/blob/a85f933ed0bcdefd47e70719a3b8d2f98b840897/app/streaming/audio/renderers/sdlaud.cpp> |
| session.cpp | <https://github.com/moonlight-stream/moonlight-qt/blob/a85f933ed0bcdefd47e70719a3b8d2f98b840897/app/streaming/session.cpp> |
| bandwidth.cpp | <https://github.com/moonlight-stream/moonlight-qt/blob/a85f933ed0bcdefd47e70719a3b8d2f98b840897/app/streaming/bandwidth.cpp> |
| streamingpreferences.h | <https://github.com/moonlight-stream/moonlight-qt/blob/a85f933ed0bcdefd47e70719a3b8d2f98b840897/app/settings/streamingpreferences.h> |
| nvhttp.cpp | <https://github.com/moonlight-stream/moonlight-qt/blob/a85f933ed0bcdefd47e70719a3b8d2f98b840897/app/backend/nvhttp.cpp> |
| nvpairingmanager.cpp | <https://github.com/moonlight-stream/moonlight-qt/blob/a85f933ed0bcdefd47e70719a3b8d2f98b840897/app/backend/nvpairingmanager.cpp> |
| computermanager.cpp | <https://github.com/moonlight-stream/moonlight-qt/blob/a85f933ed0bcdefd47e70719a3b8d2f98b840897/app/backend/computermanager.cpp> |

### 12.4 第三方依赖（仅列本文引用）

| 组件 | 链接 |
|---|---|
| FFmpeg | <https://github.com/FFmpeg/FFmpeg> |
| SDL2 | <https://github.com/libsdl-org/SDL> |
| Qt | <https://www.qt.io/> |
| Opus | <https://opus-codec.org/> |
| Sunshine（主机端，交叉验证） | <https://github.com/LizardByte/Sunshine> |

---

## 13. 操作记录（可复现）

```bash
# 1) 克隆（浅克隆，不拉子模块）
git clone --depth 1 --single-branch https://github.com/moonlight-stream/moonlight-qt.git /tmp/research/moonlight-qt
git clone --depth 1 --single-branch https://github.com/moonlight-stream/moonlight-common-c.git /tmp/research/moonlight-common-c

# 2) 固定版本 + 子模块对齐
cd /tmp/research/moonlight-qt && git log -1 --format='%H %ad %s' --date=iso
git ls-tree HEAD moonlight-common-c/       # -> b618ef257573b49d779ed8bf47ff1f46deca7154
cd /tmp/research/moonlight-common-c && git log -1 --format='%H'

# 3) 阅读（示例）
wc -l src/Limelight.h src/VideoDepacketizer.c src/RtpVideoQueue.c
grep -n 'RTPA_DATA_SHARDS' src/RtpAudioQueue.h
grep -n 'CAPABILITY_PULL_RENDERER' app/streaming/video/ffmpeg.cpp
grep -n 'LiWaitForNextVideoFrame' src/VideoDepacketizer.c

# 4) 清理
rm -rf /tmp/research/moonlight-qt /tmp/research/moonlight-common-c
```

---

## 14. 一句话总结

Moonlight 是一个“协议引擎（common-c）+ 平台解码渲染（qt）”分工清晰的 GameStream 客户端：FEC/抖动/恢复策略完善、Pacer 帧节奏专业、零拷贝渲染覆盖主流 GPU；但它**没有码率自适应、没有 A/V 同步器**，且两个仓库都是 GPLv3，因此**不能作为 EasyRemote 的闭源客户端内核**。可复用价值最高的不是代码，而是它的**协议行为、恢复策略与延迟指标体系**——这些足够支撑 EasyRemote 自研一套“兼容 Moonlight 主机、许可干净”的客户端。

---


