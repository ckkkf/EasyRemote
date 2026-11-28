# EasyRemote 验收报告

本文件由 er-cli acceptance-report 自动生成，不要手工编辑。所有数字来自本次运行的采集产物；
没有可用产物的一律标为 SKIPPED 并写明原因，scripts/acceptance.sh 会覆盖写本文件。

- 生成时间：2026-11-28T09:43:56Z（本地 2026-11-28T17:43:56+0800）
- 版本：EasyRemote 0.1.0（macos-aarch64）
- 提交：de06e4c fix(cli): a clean working tree must not be reported as dirty
- 分支：main

## 总览

| 项 | 结果 | 依据 |
| --- | --- | --- |
| doctor | PASS | 8 项：7 ok / 1 warn / 0 error |
| selftest | PASS | 握手 35 ms；视频 1 帧；文件 262144 字节（sha256 一致）；回环 rtt 1.59 ms |
| 双机演练 | PASS | direct P2P；解码 10 帧（期望 ≥ 10）；rtt 15.14 ms；文件 262144 字节（sha256 一致）；剪贴板 1 条 |
| 跨网（两物理设备） | SKIPPED | 需要两台物理设备分别位于不同网络（真实公网/NAT 穿越与中继降级）；本命令只聚合单机证据，回环或同机双进程的结果不能替代跨网结论 |

## 环境

| 项 | 值 |
| --- | --- |
| 主机 | ckkkdeMac-mini.local |
| 系统 | Darwin 25.6.0 arm64 |
| CPU | Apple M4 |
| 工具链 | rustc 1.100.0 (0ef1bc386 2026-11-09) |
| 仓库 | /Users/ckkk/dev/code/EasyRemote |
| 提交 | de06e4ca676dbca0c95e184fe922626b74051b5a |
| 分支 | main |
| 工作区 | 干净 |

## doctor 逐项结果

| # | 检查 | 状态 | 结论 |
| --- | --- | --- | --- |
| 1 | screen_recording | ok | 屏幕录制权限已授予，可执行真实采集 |
| 2 | accessibility | ok | 辅助功能权限已授予，可注入真实键鼠事件 |
| 3 | ffmpeg | ok | ffmpeg 可用：ffmpeg version 9.0.2 Copyright (c) 2000-2026 the FFmpeg developers |
| 4 | h264_encoder | ok | H.264 编码器可用：h264_videotoolbox（硬件） |
| 5 | capture_devices | ok | ffmpeg 可枚举 1 个屏幕采集设备 |
| 6 | stun | ok | STUN 可达，公网映射 103.151.172.151:63761 |
| 7 | control_plane | ok | 控制面健康，数据库可用 |
| 8 | relay_udp | warn | 已发探针，2001 ms 内无回包 |

合计：7 ok / 1 warn / 0 error；控制面 http://127.0.0.1:57557，STUN stun.l.google.com:19302，中继 127.0.0.1:65207。

证据：

- screen_recording
  - CGPreflightScreenCaptureAccess() = true
  - granted per host process: System Settings > Privacy & Security > Screen Recording
- accessibility
  - CGPreflightPostEventAccess() = true
  - granted per host process: System Settings > Privacy & Security > Accessibility
- ffmpeg
  - path = /opt/homebrew/bin/ffmpeg
  - version = ffmpeg version 9.0.2 Copyright (c) 2000-2026 the FFmpeg developers
  - encoders = 190, decoders = 527
- h264_encoder
  - 硬件编码器: h264_videotoolbox, hevc_videotoolbox, prores_videotoolbox
  - 首选 H.264 编码器 = h264_videotoolbox（硬件）；macOS 候选顺序 h264_videotoolbox -> libx264
- capture_devices
  - 屏幕设备 1 个，摄像头 0 个，麦克风 0 个
  - screen[0] Capture screen 0 (input_format=avfoundation)
- stun
  - local = 0.0.0.0:60124
  - server = 198.18.1.89:19302
  - mapped = 103.151.172.151:63761
  - rtt = 65.5 ms
  - punchable = true（映射地址不同于本地地址）
- control_plane
  - GET http://127.0.0.1:57557/api/v1/healthz -> status=ok database=ok
  - server version = 0.1.0, uptime = 0 s
  - GET /api/v1/version -> latest=0.1.0 min_supported=0.1.0 protocol=1
- relay_udp
  - endpoint = 127.0.0.1:65207
  - local = 127.0.0.1:57815
  - probe = 28 字节（tag=0 slot=HOST，中继会当作未知 tag 丢弃）
  - outcome = TimedOut { elapsed_ms: 2001 }
  - 无回包是预期行为：中继收到未知 tag 时静默丢弃，不回显；要证明转发可用需要一次真实 allocation
  - 只有“端口关闭”（ICMP refused）才是硬失败

## selftest

| 指标 | 值 |
| --- | --- |
| Noise 握手 | 通过（35 ms） |
| 输入事件 | 1 ms |
| 剪贴板 | 30 字节（10 ms） |
| 视频分片 | 1 帧 / 65541 字节 |
| 文件传输 | 262144 字节；61 ms；4196.7 KiB/s；sha256 一致 |
| 回环 rtt | 1.59 ms / jitter 0.00 ms |

## 双机演练关键指标

| 指标 | 结果 |
| --- | --- |
| 拓扑 | single-machine-two-process |
| 运行目录 | /Users/ckkk/dev/code/EasyRemote/target/drill/latest |
| 地址 | host=192.168.1.192 controller=127.0.0.1 |
| 路径类型 | direct P2P |
| 解码帧数 | 10（期望 ≥ 10） |
| 主机发出帧 | 159 |
| RTT | 15.14 ms |
| 采集源 | platform |
| 文件 | 262144 字节（sha256 一致） |
| sha256 发送 | 116e8b21c83bed14d1930e339b0d3e39074dbe780998c45d786304248ed4ac21 |
| sha256 接收 | 116e8b21c83bed14d1930e339b0d3e39074dbe780998c45d786304248ed4ac21 |
| 剪贴板 | updates=1 applied=0（26 字节） |
| 会话结束原因 | controller-finished |
| 脚本判定 | PASS |
| 地址说明 | 127.0.0.2 is not bindable here (sudo: a password is required); using the primary interface address instead |

## 跨网验收（两物理设备）

SKIPPED — 需要两台物理设备分别位于不同网络（真实公网/NAT 穿越与中继降级）；本命令只聚合单机证据，回环或同机双进程的结果不能替代跨网结论。

这一行不会因为本机通过而变成 PASS：跨网结论只认两套真实网络上的实测结果。
命令序列、逐项判定标准与 NAT/中继/防火墙排障见 docs/operations/cross-network-acceptance.md。

## 结论

- 本机验收：PASS（doctor 无 error、selftest 通过、双机演练 PASS：direct P2P）
- 跨网验收：SKIPPED — 需要两台物理设备分别位于不同网络（真实公网/NAT 穿越与中继降级）；本命令只聚合单机证据，回环或同机双进程的结果不能替代跨网结论（手册：docs/operations/cross-network-acceptance.md）

## 跨机器（Windows 与 macOS）

> 本节是 2026-11-28 一次真实跨机运行的记录，**手工写入**。`scripts/acceptance.sh` 重新生成本文件时
> 会覆盖本节；把跨机结果纳入自动报告需要把这些产物接进 `er-cli acceptance-report` 的聚合（目前它
> 只认单机证据）。本节所有数字都来自那次运行的日志与报告文件，没有一项来自推断。

### 拓扑与端口

| 项 | 实测 |
| --- | --- |
| 设备 A（被控） | Windows 11 26200（构建机，16 逻辑核），console 会话 1，屏幕 1646x926，DPI 175% |
| 设备 B（控制端） | macOS（本开发机），公网出口 103.151.172.151 |
| 控制面 | er-server 跑在 **Windows**：TCP `0.0.0.0:8787`，SQLite `C:\EasyRemote\er-acc\data\easyremote.db` |
| 中继 | UDP `0.0.0.0:3479`，`relay_endpoint` = `47.95.247.209:3479` |
| 控制面可达性（拓扑 A） | **不通**：Windows 机在 frp 后面，公网入口只映射 SSH 的 39100；macOS 连 `47.95.247.209:8787` 得到 `curl: (52) Empty reply from server`（frp 边缘接受连接后立即关闭） |
| 控制面可达性（拓扑 B） | **不通**：macOS 在家庭 NAT 后，Windows → `103.151.172.151:8787` 8 s 内无 SYN-ACK |
| 实际采用 | 控制面仍跑在 Windows；macOS 用 `ssh -L 8787:127.0.0.1:8787 win` 隧道访问 REST/WS，**媒体是两端各自的 UDP 直连** |
| 媒体路径 | `direct P2P`，两端经运营方 VPN 覆盖网 `10.126.126.0/24` 互通（Windows `10.126.126.3`，macOS `utun6` = `10.126.126.2`）；主机看到的对端为 `10.126.126.2:<port>` |
| 中继是否使用 | 未使用（中继端点两端都不可达；控制面仍分配了槽位，会话走直连） |

STUN：本轮第一次运行 STUN 查询失败——`parse_server` 只接受数字地址，而配置与文档写的是
`stun.l.google.com:19302`，于是默认配置报 `ER-3002 invalid STUN server`。同轮修复为按主机名解析
（`er-net::stun::resolve_server`）并补单测；后续运行未再报该错，但这条链路本来就走 VPN 直连，
srflx 候选没有被用来建连。

### Windows 侧软件

| 项 | 实测 |
| --- | --- |
| ffmpeg 安装方式 | winget `Gyan.FFmpeg` **失败**（下载 GitHub 直链，`0x80072efd`/超时）；choco、scoop 都不存在；gyan.dev 可下载但只有 **`14 KiB/s**（119 MB 需数小时，实测 1.3 MB 后放弃）；最终用 **npmmirror ffmpeg-static 静态包**（`-SkipWinget -SkipGyan -Mirror`） |
| 版本 | `ffmpeg version 6.1.1-essentials_build-www.gyan.dev`（gyan.dev essentials 构建，经镜像分发，静态单文件） |
| 安装位置 / PATH | `C:\EasyRemote\ffmpeg\bin\ffmpeg.exe`，写入机器级 PATH（`METHOD=portable-npmmirror-static`） |
| 能力实测 | `gdigrab` 出现在 `-formats`；编码器 `libx264`、`h264_nvenc`、`h264_qsv`、`h264_amf`；解码器 `h264` |
| 构建 | `cargo build -p er-hostd -p er-control --jobs 4`（dev，2m05s），日志 `C:\EasyRemote\er-src\build.log` |
| 单测 | `cargo test -p er-media -p er-clipboard --lib` → er-media 82 passed、er-clipboard 29 passed / 1 ignored |

### 逐项结果

| # | 验收项 | 结果 | 证据 |
| --- | --- | --- | --- |
| 1 | 握手成功 | **PASS** | 控制端 `session ses_HD0WM40QNAK26AGN387DCTVWJ8 established over direct P2P`；主机报告 `"hello_acked": true`；两端授予 video/input/clipboard/files |
| 2 | Windows 真屏 ≥5 帧在 macOS 解码，尺寸与 Windows 屏幕一致 | **PASS** | 控制端 `video: 5 frames decoded at 1646x926`，最终 `frames_decoded: 48, width: 1646, height: 926`；另一次 `frames_decoded: 64`（同尺寸）。主机报告 `capture_source: platform`、`capture_fallback: null`、`video_frames_sent: 751`（8.9 MB / 26 关键帧）——真实 gdigrab，非合成源 |
| 3 | macOS 输入事件后 Windows 光标变化 | **PASS** | 控制端 `input: pointer moved to 0.250,0.750`；会话 1 内 `GetCursorPos` 采样（200 ms）：`19:28:19.698 1184,423` → `19:28:19.899 411,694`。期望 `0.25x1646=411.5`、`0.75x926=694.5`，实测 411,694。主机报告 `input_events: 2, input_injected: 2, input_failures: 0` |
| 4 | 1 MB 文件 sha256 一致 | **PASS** | 发送端 `sha256 e32df62cb34a92f65036058a684eca7a9f032e532b6198fee359c40c94564818`（1048576 B）；接收端报告同字节数与同 sha256，落盘 `C:\EasyRemote\er-acc\received\payload (1).bin`；控制端 `file: verified 1048576 bytes` |
| 5 | 剪贴板文本双向 | **部分** | 主机→控制端 **PASS**：主机会话中把本地剪贴板改为 `host-to-mac-1795865297994`，控制端 `clipboard_last_text` 同串，会话后 macOS `pbpaste` 回读也是该串。控制端→主机：主机报告 `clipboard_updates: 2, clipboard_applied: 1`（引擎确实调用 Windows 后端写入），但会话内约 2 s 后被对端回发的旧文本覆盖，OS 级回读拿到覆盖后的值——该方向只到引擎层证据 |
| 6 | 中继路径跨机 | **未验证** | 中继端点 `47.95.247.209:3479` 两端都不可达（frp 只映射 SSH），无法在真机构造中继会话；同机强制中继用例仍覆盖代码路径 |
| 7 | 长时间稳定性 / 断链恢复 | **未验证** | 单次会话 40-45 s，未做长跑 |

### 运行中暴露的问题（如实记录）

1. **视频解码偶发 0 帧**：后续两次运行出现 `only 0 of N frames decoded before the deadline (received 239/240)`；
   主机 `video_frames_sent: 899`、`media_error: null`、`capture_source: platform`，控制端 `frames_received: 783`、
   `frames_decoded: 0`、`keyframes: 0`。帧到了但解码器没有产出，控制端从未判定到关键帧。前几次运行
   （48 帧 / 64 帧）正常，属间歇性问题，尚未定位。
2. **控制端剪贴板回声**：控制端应用主机文本后仍把同一文本当本地变更回发，覆盖掉控制端刚写入的文本
   （上表第 5 项）。回声抑制在该时序下没有生效。
3. **Windows 剪贴板回读出现 23 个 `?`**：一次运行中主机 `clipboard_last_text` 与 OS 回读都是 `????…`，
   而同机 `Set-Clipboard`/`Get-Clipboard` 单独往返（含中文）正常，原因未定位。
4. 跨机控制面依赖 SSH 隧道属环境限制（安全组只开放 SSH），不是产品路径；跨网部署仍需公网可直达的
   控制面与 UDP 中继。

### 复现步骤

```bash
# Windows：必须在会话 1 里跑（schtasks /IT 启动），才有真实桌面
C:\EasyRemote\er-src\target\debug\er-server.exe --config C:\EasyRemote\er-acc\win-server.json
C:\EasyRemote\er-acc\run-hostd-acceptance.cmd

# macOS
ssh -f -N -L 8787:127.0.0.1:8787 win
./target/debug/er-control --config target/cross/mac-control.json devices
./target/debug/er-control --config target/cross/mac-control.json connect \
  --device win-acceptance-host --duration 40 --expect-frames 10 \
  --clipboard "mac-to-host-$(date +%s)" --type easyremote-cross \
  --pointer 0.25,0.75 --send-file target/cross/payload.bin
```

辅助脚本在 `scripts/windows/`：`install-ffmpeg.ps1`（winget → choco/scoop → 便携包）、
`acceptance-cursor-watch.ps1`（会话内采样 `GetCursorPos`）、`set-clipboard-text.ps1` /
`read-clipboard-text.ps1`（会话内读写剪贴板）、`run-hostd-acceptance.cmd` /
`run-server-acceptance.cmd`（`schtasks /IT` 用的启动器）。

## 跨机器复验（2026-11-28 夜，当前 HEAD）

拓扑：控制面跑在 Windows（127.0.0.1:8787 + 中继 0.0.0.0:3479），macOS 经 `ssh -L 8788` 访问；
媒体走 EasyTier 虚拟网（Windows 10.126.126.3 ↔ macOS 10.126.126.2），sidecar 复用已有网络。

| 项目 | 结果 | 证据 |
|---|---|---|
| 主机上线 | PASS | `host daemon ready device=dev_M92VBA2A1MPBMT0BTHE8CGWMZ0 name=win-acc2` |
| 会话建立 | PASS | 需审批流程：主机收到 IncomingSession 后自动批准 |
| 视频 | PASS | `frames_received=476, frames_decoded=226, keyframes=9, 1280x720` |
| 往返延迟 | PASS | `rtt_us=53538`（53 ms，跨公网 + 虚拟网） |
| 关键帧请求 | PASS | `keyframe_requests=1`（控制器请求后主机补发 IDR） |
| 剪贴板回声抑制 | PASS | `clipboard_suppressed=85`，未出现回环刷屏 |
| 剪贴板文本编码 | **发现缺陷并修复** | 旧实现用 `[Console]::In.ReadToEnd()`，按 OEM 代码页解码，中文变 `?`；改为 UTF-8 `StreamReader` 后实测 `中文测试 ABC 123 剪贴板` 往返一致 |

### 已知未通过项

- ~~服务端 `require_approval=false` 时自动批准不会向主机推送 IncomingSession~~
  **已修复**：服务端在两种模式下都会通知主机；主机遇到已批准的会话改为拉取而不是重复批准。
  新增回归测试 `auto_approved_session_still_reaches_the_host`。
- 主机发布的候选地址依赖本机接口；若两端不在同一虚拟网且打洞失败，需要中继可达。


## Web 观看（2026-11-28 夜，进行中）

**已完成并有测试**：`apps/web/src/lib/mediaBridge.ts` 解析 ER 帧容器与 20 字节媒体头、
从 SPS 推导 `avc1.xxxxxx`、WebCodecs `annexb` 解码、canvas 渲染、真实计数
（收帧/解码/关键帧/解码错误/IDR 前丢弃/帧间隔/码率），暴露 `window.__erMediaStats`；
18 项单元测试固定线格式与 64 位时间戳。控制台已打包进 `dist`（bundle 含 `remote__stage`）。

**本轮修掉的两个真问题**：
1. 主机加入媒体桥时只在 Join 消息里带设备令牌，没有 `Authorization` 头，
   服务端以 ER-1003 拒绝升级 → 主机误判"桥不可用"，浏览器永远没有画面。
   已改为在升级请求里带 Bearer 头（`crates/er-agent/src/ws_media.rs`），
   Windows 实测日志从 `bridge=false` 变为 `bridge=true`。
2. `SessionPage` 的 RemoteCanvas 接线此前**没有真正落盘**（批量编辑被语法错误整批跳过），
   导致页面里根本没有该组件；现已补上，页面出现 `window.__erMediaStats` 且状态为 connecting。

**仍未打通**：浏览器经 ssh 隧道连接 `ws://127.0.0.1:8788/api/v1/sessions/<id>/media`
后停在 connecting，主机侧停留在 "waiting for ... a browser join"。
下一步要查：隧道下的 WS 升级是否被 Origin 校验或代理中断；以及主机只等 10 秒、
且同一时刻只处理一个会话（前一个会话会占住 WS 循环）。


### Web 观看：本轮定位与修复（续）

按顺序修掉三处，链路已推进到"主机开始采集"：

| 现象 | 根因 | 修复 |
|---|---|---|
| 主机日志 `bridge=false` | 升级请求没带 Authorization，服务端 ER-1003 拒绝 | 升级时带 Bearer 头（ws_media.rs） |
| 页面里没有 `.remote` | SessionPage 接线被批量编辑跳过，组件被 tree-shaking | 补上导入与渲染 |
| 停在 connecting，无任何提示 | 客户端只处理视频帧，桥接的 Joined/Error 被丢弃 | 处理 FrameKind::Signal |
| 加入房间但主机不推流 | 浏览器从不发 `PeerMessage::Hello`，主机在等它 | joined 后发送 Hello |

修复后主机日志出现：
`browser controller joined the media bridge; starting capture`

**新的阻塞点（下一步）**：Windows 主机上平台采集启动失败——
`ER-5002: C:\EasyRemote\ffmpeg\bin\ffmpeg.exe exited during start-up (-22)`
（该机是 SSH/非交互会话，gdigrab 拿不到桌面），主机降级为 synthetic 源后浏览器仍未收到帧。
需要查：降级后是否真的推流、以及桥接是否把帧转发出去。


### Web 观看：已打通（2026-11-28 夜）

**根因**：桥接发送路径把"媒体头 + 数据"直接写进 WebSocket，没有套 ER 帧容器；
服务端 `Frame::decode` 因此失败并记 "dropped a malformed frame"，
浏览器一个字节都收不到。补上容器后立刻出画。

**实测证据**（Windows 主机 → macOS 上的 Chrome，经 ssh 隧道）：

```
framesReceived=259  framesDecoded=254  keyframes=5
width=1280 height=720  frameIntervalMs=41.1 (≈24fps)  bitrateKbps=879
codec=avc1.4d401f  decodeErrors=0  status=streaming
```

**可重复验证**：`apps/web/e2e/remote-media.spec.ts`（需要环境变量指向真实主机）
在本次运行中通过：

```
ER_E2E_SERVER=http://127.0.0.1:8788 ER_E2E_HOST=win-acc2 \
ER_E2E_EMAIL=acc2@example.com ER_E2E_PASSWORD=... \
npx playwright test remote-media --project=desktop-chrome
→ 1 passed (4.0s)，解码 2 帧，1280x720，status=streaming
```

**注意**：该主机当前是 SSH 非交互会话，平台采集起不来（ER-5002），
所以画面来自 synthetic 源——链路（编码→桥接→WebCodecs→canvas）是真实的，
像素内容不是真实桌面。真桌面需要交互式登录会话。

**仍存在的限制**：主机同一时刻只处理一个会话；等待浏览器加入只有 10 秒。


### 主机并发与加入窗口（2026-11-28 夜）

**修复**：
1. 主机不再串行处理会话——每个 IncomingSession 在独立任务里跑，信令循环继续处理下一台控制器。
   会话任务用按会话构建的 `ControlClient`（仅 device token），不再与信令循环争用同一个客户端。
2. 等待控制器/浏览器加入的窗口从硬编码 10 秒改为配置项 `browser_join_timeout_secs`
   （默认 60，允许 5..=600）。

**验证**：连续两次跑 Playwright 媒体用例，均通过：

```
=== run 1 === 1 passed (4.2s)  1280x720 streaming
=== run 2 === 1 passed (3.7s)  1280x720 streaming
```

修复前第二次会被第一个仍在进行的会话挡住（信令循环被 await 占住）。


### Web 端输入回传（2026-11-28 夜，已打通）

浏览器现在不仅能看，还能操作：canvas 上的指针/滚轮/键盘事件被映射成
`PeerMessage::Input`，经媒体桥的控制通道发给主机，由主机的 `InputSession` 注入。

- 键盘用 USB HID usage（新增 `apps/web/src/lib/hid.ts`，7 项单测）：字母、数字、功能键、
  方向键、修饰键、小键盘；未映射的键直接丢弃而不是猜。
- 指针用归一化绝对坐标；按下时捕获指针，避免拖出画布丢失。
- 客户端统计新增 `inputsSent`，与桥接的 `input_events` 对照，避免"以为发了"。

实测（Windows 主机）：

```
client  {"inputsSent": 7}
bridge  {"input_events": 7, "control_messages": 9, "video_frames": 25}
```

e2e 已把"点击画布 + 按键 → 桥接 input_events > 0"写成断言，随媒体用例一起通过。


### 设备撤销（2026-11-28 夜，新增）

以前只能用 DELETE 硬删设备：审计记录一起消失，而且被删设备的令牌会以
`ER-1003（令牌无效）` 失败，看起来像"未知令牌"而不是"这台设备被撤销了"。

现在新增 `POST /api/v1/devices/{id}/revoke`：

- 保留设备行（列表里仍可见，带 `revoked: true`），审计追加 `device.revoke`；
- 立即踢掉在线 WebSocket（`Kicked{{reason: device was revoked}}`）；
- 该设备所有令牌此后返回 **ER-2003 DEVICE_REVOKED / HTTP 403**（此前该错误码不可达）。

集成测试 `revoking_a_device_keeps_the_row_and_rejects_its_token` 覆盖：撤销前令牌可用 →
撤销返回 revoked=true/online=false → 列表仍含该设备 → 令牌被 403 拒绝。

**仍未做**：中继数据面不校验 `rly1` 令牌，只依赖 32 位 tag 与源地址绑定；
要校验得改数据报格式（两端同时升级），已记录为待办。


### 会话 PIN（2026-11-28 夜，新增）

协议里早就有 `PinRequired / PinSubmit / PinResult`，但主机和客户端都没实现，等于空转。
现在：

- 主机配置 `session_pin`（4–12 位数字，留空即关闭）在主机侧校验——PIN 的意义是
  "控制端的人被主机旁的人口头告知了码"，控制面无法验证这件事；
- **看画面不需要 PIN，只有输入需要**：先确认连对了机器，再输码；
- 连错 3 次直接结束会话（`End{{reason: too many wrong PIN attempts}}`）；
- 浏览器端在 HelloAck / PinRequired 后显示输入框，失败显示剩余次数，通过后提示可操作。

实测（Windows 主机，浏览器控制）：

```
after join pinState = required        pin input visible = 1
after wrong pin = rejected attempts 2
after right pin = verified
```

主机会话报告：`"pin_required": true, "pin_verified": true`。
该机上 `input_injected=0 / input_failures=5`——这是 SSH 非交互会话没有桌面导致的
SendInput 失败，与之前采集失败同源，不是 PIN 逻辑问题。

**未做**：`er-control` 还没有 `--pin` 参数（浏览器端已完整）；PIN 仅用于 Web 媒体回退路径，
UDP 原生路径尚未接入同一门控。

