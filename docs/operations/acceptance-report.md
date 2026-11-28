# EasyRemote 验收报告

本文件由 er-cli acceptance-report 自动生成，不要手工编辑。所有数字来自本次运行的采集产物；
没有可用产物的一律标为 SKIPPED 并写明原因，scripts/acceptance.sh 会覆盖写本文件。

- 生成时间：2026-11-28T09:42:12Z（本地 2026-11-28T17:42:12+0800）
- 版本：EasyRemote 0.1.0（macos-aarch64）
- 提交：2f926d4 docs: cross-network acceptance manual and acceptance tooling references
- 分支：main

## 总览

| 项 | 结果 | 依据 |
| --- | --- | --- |
| doctor | PASS | 8 项：7 ok / 1 warn / 0 error |
| selftest | PASS | 握手 35 ms；视频 1 帧；文件 262144 字节（sha256 一致）；回环 rtt 1.43 ms |
| 双机演练 | PASS | direct P2P；解码 10 帧（期望 ≥ 10）；rtt 15.10 ms；文件 262144 字节（sha256 一致）；剪贴板 1 条 |
| 跨网（两物理设备） | SKIPPED | 需要两台物理设备分别位于不同网络（真实公网/NAT 穿越与中继降级）；本命令只聚合单机证据，回环或同机双进程的结果不能替代跨网结论 |

## 环境

| 项 | 值 |
| --- | --- |
| 主机 | ckkkdeMac-mini.local |
| 系统 | Darwin 25.6.0 arm64 |
| CPU | Apple M4 |
| 工具链 | rustc 1.100.0 (0ef1bc386 2026-11-09) |
| 仓库 | /Users/ckkk/dev/code/EasyRemote |
| 提交 | 2f926d486cfa1990fc7341198af68a7b7a0f9c47 |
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
| 6 | stun | ok | STUN 可达，公网映射 103.151.172.151:61685 |
| 7 | control_plane | ok | 控制面健康，数据库可用 |
| 8 | relay_udp | warn | 已发探针，2001 ms 内无回包 |

合计：7 ok / 1 warn / 0 error；控制面 http://127.0.0.1:57102，STUN stun.l.google.com:19302，中继 127.0.0.1:62576。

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
  - local = 0.0.0.0:65109
  - server = 198.18.1.89:19302
  - mapped = 103.151.172.151:61685
  - rtt = 67.7 ms
  - punchable = true（映射地址不同于本地地址）
- control_plane
  - GET http://127.0.0.1:57102/api/v1/healthz -> status=ok database=ok
  - server version = 0.1.0, uptime = 1 s
  - GET /api/v1/version -> latest=0.1.0 min_supported=0.1.0 protocol=1
- relay_udp
  - endpoint = 127.0.0.1:62576
  - local = 127.0.0.1:54428
  - probe = 28 字节（tag=0 slot=HOST，中继会当作未知 tag 丢弃）
  - outcome = TimedOut { elapsed_ms: 2001 }
  - 无回包是预期行为：中继收到未知 tag 时静默丢弃，不回显；要证明转发可用需要一次真实 allocation
  - 只有“端口关闭”（ICMP refused）才是硬失败

## selftest

| 指标 | 值 |
| --- | --- |
| Noise 握手 | 通过（35 ms） |
| 输入事件 | 1 ms |
| 剪贴板 | 30 字节（9 ms） |
| 视频分片 | 1 帧 / 65541 字节 |
| 文件传输 | 262144 字节；61 ms；4196.7 KiB/s；sha256 一致 |
| 回环 rtt | 1.43 ms / jitter 0.00 ms |

## 双机演练关键指标

| 指标 | 结果 |
| --- | --- |
| 拓扑 | single-machine-two-process |
| 运行目录 | /Users/ckkk/dev/code/EasyRemote/target/drill/latest |
| 地址 | host=192.168.1.192 controller=127.0.0.1 |
| 路径类型 | direct P2P |
| 解码帧数 | 10（期望 ≥ 10） |
| 主机发出帧 | 159 |
| RTT | 15.10 ms |
| 采集源 | platform |
| 文件 | 262144 字节（sha256 一致） |
| sha256 发送 | db44931ed29fbcbda4dca540808e6455d625aafb5fee4dad8b0822513d29f70d |
| sha256 接收 | db44931ed29fbcbda4dca540808e6455d625aafb5fee4dad8b0822513d29f70d |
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
