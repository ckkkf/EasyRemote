# EasyRemote 跨网（两物理设备）验收手册

本手册描述**在两台物理设备、两套真实网络**上验收 EasyRemote 的完整流程：前置条件、
命令序列、逐项判定标准、NAT/中继/防火墙/权限排障，以及证据归档方式。

先读这一条：**本机回环与同机双进程的演练结果不能替代本手册的任何一条结论。**
scripts/drill_two_hosts.sh 与 scripts/acceptance.sh 证明的是"协议栈、控制面、采集、
编解码、输入、剪贴板、文件传输在真实进程间可用"；它们**没有**、也不可能证明 NAT
穿越、公网中继、跨网时延与丢包下的行为。acceptance-report 里"跨网（两物理设备）"
一行恒为 SKIPPED：只有在两台真机上按本手册跑完并把结果归档后，才能在报告之外写
"跨网验收通过"。

## 1. 前置条件

### 1.1 硬件与网络

| 项 | 要求 | 说明 |
| --- | --- | --- |
| 设备 A（被控/主机） | 一台物理机，带桌面与会话 | macOS 需"屏幕录制"与"辅助功能"权限；Linux/Windows 的采集与注入在本仓库尚未真机验证，如实标注为未验证 |
| 设备 B（控制端） | 一台物理机 | 与本机演练中的控制器同代码路径 |
| 网络 | A、B 处于**不同网络出口** | 至少一侧在 NAT 后；两端都在同一个 NAT 后面时，那是局域网直连，不是跨网 |
| 控制面 | 一台有公网地址的机器（VPS 或既有部署） | 提供 TCP 控制面与 UDP 中继，见 1.2 |
| 公网 STUN | 可达的公网 STUN（默认 stun.l.google.com:19302） | 只用于候选收集；不可达时只剩中继路径 |

### 1.2 端口与地址

| 用途 | 协议 | 服务端监听 | 期望可达性 |
| --- | --- | --- | --- |
| 控制面 REST + WS | TCP | 例如 0.0.0.0:8787 | 两台设备都能访问；公网建议 TLS（https/wss） |
| 中继 | UDP | 例如 0.0.0.0:3479 | 两台设备都能发 UDP 到它；relay_endpoint 必须是设备访问得到的地址 |
| 媒体直连 | UDP | 设备自身随机端口 | 由打洞结果决定，不保证 |

控制面配置模板见 deploy/server.example.json。跨网部署至少改这三项：

```json
{
  "bind": "0.0.0.0:8787",
  "relay_bind": "0.0.0.0:3479",
  "relay_endpoint": "<公网IP>:3479"
}
```

relay_endpoint 如果保持 127.0.0.1:3479，两台设备会拿到一个指向自己的中继地址，
强制中继用例必然失败——这是最常见的配置错误。

### 1.3 软件与权限

| 项 | 检查命令 | 通过标准 |
| --- | --- | --- |
| 版本一致 | er-cli version（两端各跑一次） | 版本号与协议版本一致 |
| 主机权限 | er-cli doctor --server <URL> --relay <HOST:PORT> | screen_recording 与 accessibility 均为 ok |
| ffmpeg | 同上（ffmpeg / h264_encoder 项） | 编码器为硬件或 libx264 |
| 控制面 | curl -fsS <URL>/api/v1/healthz | {"status":"ok",...} |
| 中继可达 | er-cli doctor --relay <HOST:PORT> 的 relay_udp 项 | ok 或 warn（warn = 静默丢弃，属设计）；error 才是不可用 |

macOS 上 screen_recording = false 时不要继续：采集会降级为合成源，主机报告会出现
capture_fallback，那样的"通过"不能代表真实画面。

## 2. 配置与命令序列

先注册一个专用账号（控制面 API），两台设备用同一账号归属不同设备：

```bash
curl -sS -X POST "<URL>/api/v1/auth/register" \
  -H 'content-type: application/json' \
  -d '{"email":"acceptance@example.com","password":"<PASSWORD>","display_name":"Acceptance"}'
```

### 2.1 主机侧（设备 A）

```bash
mkdir -p ~/.easyremote/host/received
cat > ~/.easyremote/host/config.json <<'JSON'
{
  "server_url": "<URL>",
  "email": "acceptance@example.com",
  "password": "<PASSWORD>",
  "device_name": "acceptance-host",
  "data_dir": "/Users/<you>/.easyremote/host/data",
  "receive_dir": "/Users/<you>/.easyremote/host/received",
  "bind_addr": "0.0.0.0",
  "auto_approve": false,
  "clipboard_enabled": true,
  "clipboard_allow_remote_write": false,
  "idle_timeout_secs": 45,
  "capture_width": 1280,
  "capture_height": 720,
  "capture_fps": 30,
  "capture_source": "platform",
  "bitrate_kbps": 4000,
  "gop": 60
}
JSON
chmod 600 ~/.easyremote/host/config.json

RUST_LOG=info er-hostd --config ~/.easyremote/host/config.json 2>&1 | tee ~/hostd.log
```

要点：

- bind_addr 设为 0.0.0.0（或本机对外网卡地址），不要留 127.0.0.1，否则发布的候选地址不可达。
- 跨网验收建议 auto_approve = false：人工批准本身是验收项（见 3.2）。做纯性能测量时可临时置 true。
- clipboard_allow_remote_write 默认 false：主机不把控制端的剪贴板写进本机，报告里 clipboard_applied=0 属预期。

### 2.2 控制端（设备 B）

```bash
mkdir -p ~/.easyremote/control/received
cat > ~/.easyremote/control/config.json <<'JSON'
{
  "server_url": "<URL>",
  "email": "acceptance@example.com",
  "password": "<PASSWORD>",
  "device_name": "acceptance-control",
  "data_dir": "/Users/<you>/.easyremote/control/data",
  "receive_dir": "/Users/<you>/.easyremote/control/received",
  "bind_addr": "0.0.0.0",
  "session_secs": 30,
  "approve_timeout_secs": 60,
  "clipboard_accept": false,
  "clipboard_enabled": false
}
JSON
chmod 600 ~/.easyremote/control/config.json

er-control --config ~/.easyremote/control/config.json devices
```

devices 必须能看到 acceptance-host 且 online=true。看不到就停下排查（主机未连上 WS、
账号不一致、device token 被吊销）。

### 2.3 发起会话

```bash
head -c 262144 /dev/urandom > /tmp/payload.bin
shasum -a 256 /tmp/payload.bin

er-control --config ~/.easyremote/control/config.json connect \
  --device acceptance-host \
  --duration 30 \
  --expect-frames 30 \
  --clipboard "cross-network-$(date +%s)" \
  --type "acceptance" \
  --send-file /tmp/payload.bin 2>&1 | tee ~/control.log
```

若主机侧 auto_approve=false，在主机日志出现 incoming session 后用控制面 API 批准：
POST /api/v1/sessions/{id}/approve。批准前控制端会停在
"session <id> created, waiting for host approval"。

### 2.4 强制中继（可选但强烈建议）

为了证明"直连不通时仍可用"，第二轮要让直连不可用：把控制端 bind_addr 改成只经 NAT 的
地址，或在两端防火墙上临时封住对方 UDP 直连端口。期望控制端打印
"established over relay"，且会话仍能出帧、传文件。仓库内的同机版本是
cargo test -p er-daemon --test e2e_duplex forced_relay_carries_video_and_control，
它只证明代码路径，不证明公网中继可用。

## 3. 逐项判定标准

全部项都要在**本次跨网运行**的日志里找到证据；找不到就是未验证，不是通过。

| # | 项 | 期望 | 采集位置 | 判定 |
| --- | --- | --- | --- | --- |
| 3.1 | 控制面连通 | healthz 返回 ok；主机日志出现 signalling connected | hostd.log / curl | 任一失败即中止 |
| 3.2 | 会话获批 | 控制端出现 session <id> created, waiting for host approval 并进入建立阶段 | control.log | 超 approve_timeout_secs 即失败 |
| 3.3 | 路径类型 | 首轮 established over direct P2P；强制中继轮 established over relay | control.log | 两轮各一条，缺一即未覆盖 |
| 3.4 | 视频 | video: N frames decoded，N ≥ --expect-frames | control.log | N 小于期望即失败 |
| 3.5 | 帧率/码率 | stats 行的 fps ≥ 配置 fps 的 60%；kbps 与 bitrate_kbps 同量级 | control.log | 明显偏低记为降级并写明 |
| 3.6 | 时延 | stats: ... rtt=<x>ms | control.log | 参考线：同城 < 80 ms、跨省 < 150 ms、跨洲 < 400 ms；超线不判失败但必须如实记录 |
| 3.7 | 输入 | 控制端 input: sent N characters；主机 input_events ≥ N 且 input_failures = 0 | 两端报告 | 主机 input_injected > 0 才算真的注入（需辅助功能权限） |
| 3.8 | 剪贴板 | 控制端 clipboard: sent M bytes；主机 clipboard_updates ≥ 1 | 两端报告 | clipboard_applied 在默认配置下为 0 属预期 |
| 3.9 | 文件 | 控制端 file: verified N bytes；主机 files_received[0].sha256 与发送端一致 | 两端报告 | 任一 sha256 不一致即失败 |
| 3.10 | 采集真实 | 主机报告 capture_source = platform 且 capture_fallback 为 null | 主机报告 | 出现 fallback 说明是合成画面，本轮不能算真实采集通过 |
| 3.11 | 会话收敛 | 主机 closed 有明确原因（如 controller-finished），会话在 idle_timeout_secs 内结束 | 主机报告 | 挂死不退出即失败 |
| 3.12 | doctor | 两端 er-cli doctor --server <URL> --relay <HOST:PORT> 退出码 0 | doctor 输出 | 有 error 即失败 |

## 4. 期望输出片段

控制端（字段与格式取自 crates/er-control 的真实输出；跨网时数值不同、字段相同）：

```text
session 4b1c... created, waiting for host approval
session 4b1c... established over direct P2P
video: 30 frames decoded at 1280x720 (32 received, 1048576 bytes)
clipboard: sent 26 bytes
input: sent 10 characters
file: sending /tmp/payload.bin (262144 bytes, sha256 12485e24...)
file: verified 262144 bytes, resumed_from=0, destination="/Users/<you>/.easyremote/host/received/payload.bin"
stats: decoded=30 fps=29.4 kbps=3980 rtt=42.15ms dropped=0 clipboard=0
```

主机侧报告（stdout JSON，字段取自 crates/er-daemon/src/duplex.rs 的 HostReport）：

```json
{
  "session_id": "4b1c...",
  "hello_acked": true,
  "input_events": 10,
  "input_injected": 10,
  "input_failures": 0,
  "clipboard_updates": 1,
  "clipboard_applied": 0,
  "files_received": [{ "path": ".../received/payload.bin", "sha256": "12485e24..." }],
  "video_frames_sent": 120,
  "capture_source": "platform",
  "capture_fallback": null,
  "closed": "controller-finished"
}
```

## 5. 排障表

| 现象 | 可能原因 | 判定方法 | 处理 |
| --- | --- | --- | --- |
| 停在 waiting for host approval | auto_approve=false 且未人工批准 | 主机日志有无 incoming session | 批准会话，或临时置 true 重试 |
| the host published no candidate address | 主机 bind_addr 是 127.0.0.1；或主机未连上 WS | 主机日志 signalling connected；服务端候选记录 | 改 bind_addr 为对外地址并重启 |
| 只有 established over relay，直连从不出现 | 对称型 NAT / CGNAT / 一方端口受限 | 两端 doctor 的 stun 映射地址；连跑几次 diagnose 看映射是否变化 | 对称 NAT 下直连本就不可得，"直连不可得 + 中继可用"即为有效结论 |
| relay is unavailable; direct path only | relay_endpoint 指向 127.0.0.1；UDP 未放行；NAT 未做端口转发 | er-cli doctor --relay <HOST:PORT> 的 relay_udp 项 | 修 relay_endpoint、放行 UDP、做端口转发；ICMP refused（error）才是真的不可达 |
| relay_udp 一直是 warn | 中继对未知 tag 静默丢弃（设计如此） | 同机演练中也如此 | 不作为失败；以会话是否建立为准 |
| 建立后没有画面 | 屏录权限缺失导致合成源；或解码器不可用 | 主机报告 capture_source / capture_fallback | 授权"屏幕录制"并重启 er-hostd |
| 有画面但输入无效 | 辅助功能权限缺失 | 主机报告 input_injected=0，日志 input injection is unavailable | 授权"辅助功能"并重启（TCC 变更需重启进程） |
| 会话 45 秒后自行结束 | idle_timeout_secs 默认 45，对端静默 | 主机日志 idle-timeout: no peer traffic | 调整该值或保持心跳；0 表示不设上限（会留僵尸会话） |
| the signalling socket was rejected | device token 被吊销 / 数据库重置 | 服务端设备列表 | 删除 data_dir/device.json 重启并重新注册 |
| 握手超时 | 一方防火墙丢弃对方 UDP；候选不可达 | path_errors 计数增长 | 双向放行 UDP，或改用中继验证可用性 |
| 文件校验不一致 | 磁盘写满 / 并发写同名文件 | 主机 file_failures | 清磁盘、改文件名后重试 |
| 跨网 RTT 抖动大 | 无线、跨境出口、拥塞 | 对比多行 stats | 记为链路结论，不判失败，但必须写进报告 |

## 6. 证据归档

一次跨网验收的最小证据集：

1. 两端 er-cli doctor --json 输出（含控制面与公网中继）。
2. 主机 hostd.log（incoming session、session established、session finished 与 stdout 的 HostReport JSON）。
3. 控制端 control.log（established over ...、video:、stats:、file: verified）。
4. 发送文件的 sha256 与主机收到的路径/摘要。
5. 直连轮与强制中继轮各一份（见 3.3）。

归档目录建议 docs/operations/reports/<UTC日期>-<主机名>-cross-network/，内含上述日志、
两份 doctor JSON，以及一份手写 SUMMARY.md：两台设备的网络出口、NAT 类型、路径类型、
帧数、RTT、文件大小与摘要、剪贴板结果、失败项与降级项。

若该目录里还有一份按 er-cli acceptance-report 的 DrillEvidence 字段写的 drill.json
（topology 填 two-physical-hosts），就可以重新生成报告：

```bash
er-cli acceptance-report \
  --doctor-json <host doctor.json> \
  --selftest-json <controller selftest.json> \
  --drill-dir docs/operations/reports/<...>-cross-network \
  --md docs/operations/acceptance-report.md \
  --json-out target/acceptance/acceptance.json
```

注意：acceptance-report 不会把跨网项从 SKIPPED 改成 PASS——跨网一行是常量。跨网结论写在
归档目录的 SUMMARY.md 与 RALPH.md 的进度记录里，并附上上面 5 类证据的路径；没有证据的
"通过"视为伪造。

## 7. 必须以真实公网结果为准的结论

以下结论**只能**由本手册在两台物理设备上的实测结果支撑，本机回环/同机双进程的任何数据
都不能替代：

| 结论 | 为什么本机不能代替 |
| --- | --- |
| NAT 穿越成功率（直连是否可得） | 同机双进程共用同一内核路由表，不存在 NAT 行为 |
| 对称型 NAT / CGNAT 下的降级路径 | 需要真实的 NAT 设备与运营商出口 |
| 公网中继可用性与吞吐 | 本机演练的中继是 127.0.0.1，绕过一切链路与防火墙 |
| 跨网 RTT / 抖动 / 丢包 / 帧率 | 回环 rtt 只有毫秒级，与公网无可比性 |
| 防火墙与 UDP 策略的实际效果 | 本机没有企业防火墙/安全组 |
| 真实桌面采集的画面内容 | 同机演练用真实采集，但"画面是否正确"仍需人眼在两台机器上确认 |
| 真实输入注入的语义（键鼠落到目标窗口） | 辅助功能权限下本机只能验证计数，不能验证语义 |
| 长时间（≥ 30 分钟）稳定性 | 本机演练时长以秒计 |
| 休眠 / 切换网络 / 重连恢复 | 需要真实链路中断 |

本仓库从未在两台物理设备上跑过本手册：截至最后一次提交，跨网项在 acceptance-report 中
恒为 SKIPPED，docs/architecture/known-gaps.md 的 G10 仍未关闭。跑完本手册后，请把证据
路径、日期与两台设备的公网出口写进该条目，再关闭它。
