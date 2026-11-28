# 已知差距与不一致（审计记录）

日期：2026-11-28。来源：架构文档自检 + 交叉审计。以下每一项都已在代码或文档中
标注，不允许在对外材料里当作已完成能力。

## 1. 必须先修的功能缺口

| 编号 | 问题 | 影响 | 处理 |
|---|---|---|---|
| G1 | ~~客户端没有应用入口~~ | — | 已修复：新增 `er-hostd`（主机守护进程）与 `er-control`（控制端），把注册、批准、候选交换、建连、采集/解码、输入、剪贴板、文件全部接上；仍无 GUI 外壳 |
| G2 | 会话状态机缺少 Active 写入路径，控制面停留在 approved | 诊断页无法显示“已连接”状态 | 握手成功后由 agent 上报 /sessions/{id}/active（待加路由） |
| G3 | ~~选路与中继已在会话层实现，但双端用例只跑直连~~ | — | 已修复（本轮）：双端用例 `forced_relay_carries_video_and_control` 不提交任何直连候选，只下发中继分配；真实 er-server UDP 中继转发 647 个数据报，完成握手→8 帧解码→1 条输入控制消息，且断言两个中继槽位都已绑定。真实双机/NAT 穿透仍未验证（见 G10） |
| G4 | Web 端文件传输调用 /sessions/:id/files，服务端无此路由 | 文件面板显示“未接入” | 需要设计会话内文件端点或走 peer 帧 |
| G5 | 票据双实现：er-server 为三段式 st1.…，er-crypto::ticket 为两段式 | 客户端只能用 ticket_digest，不能自行验签 | 统一到 er-server 格式并把签名逻辑下沉到 er-crypto |
| G6 | devices.revoked 无 API 置位；relay token 未被中继校验；trusted 未参与建会话决策 | 撤销/信任语义不完整 | 下阶段补设备撤销路由与中继 token 校验 |
| G7 | 音频默认编解码不一致（er-core 默认 "opus"，er-media 默认 AAC） | 配置与实现可能分叉 | 以 er-media 探测结果为准，修正 config 默认值 |

## 2. 平台能力缺口（与 docs/research/platform-capability.md 一致）

* Windows / Linux：采集与输入注入代码路径已写，未在真机验证；
* Android：仅可作观看端（系统不向普通应用开放输入注入）；
* iOS：V1 不做被控端；ReplayKit 方案受系统版本策略影响；
* Web：只能管理与观看，不能注入输入，不能采集屏幕；
* 桌面原生外壳（托盘/开机自启/安装包）与移动端外壳尚未开始。

## 2.1 双端里程碑仍有的边界（本轮如实标注）

| 编号 | 边界 | 说明 | 后续 |
|---|---|---|---|
| G8 | 双端 e2e 的采集仍是合成帧源、注入仍是记录式后端 | 双端自动化要可重复且不能移动用户鼠标，所以保留合成源/记录式注入；真实采集已单独验证：`scripts/verify_real_capture.sh` + `crates/er-media/tests/real_capture.rs`（`#[ignore]`）在本机权限 `true` 下抓 3 秒，640x360 得 136 帧、字节熵 4.1781 bits/byte、7570 种颜色、最大单色占比 0.4542；断言会拒绝纯色/空白画面。`scripts/drill_two_hosts.sh` 又用**真实平台采集**跑了一次完整会话（`capture_source=platform`，主机发出 160 帧 / 417636 字节 / 8 个关键帧，控制器解码 10 帧）。真实注入仍未验证：drill 的 `--type` 只证明事件到达主机并计入 `input_events`，没有验证屏幕上的真实效果 | 在有辅助功能权限的桌面上手工验证一次真实注入 |
| G9 | ~~主机会话没有独立的空闲/心跳超时~~ | — | 已修复（提交 `0dbb2aa`）：`HostRuntimeConfig.idle_timeout` 默认 45s（配置项 `idle_timeout_secs`，0 关闭），完全无对端流量时以 `idle-timeout: no peer traffic for <ms>` 结束会话并写入报告；用例 `host_bounds_the_session_when_the_controller_goes_silent` 用 600ms 预算跑真实控制面 + Noise/UDP，实测 665ms 退出且无 HelloAck |
| G10 | 双端 e2e 在同一台机器上跑（127.0.0.1 直连，候选表含回环） | 未覆盖 NAT 穿透、真实 STUN、跨网中继 | 两台真机 + 公网控制面复验 |
| G11 | **跨机器真人验收仍未完成：需要两台物理设备** | 本仓所有双端证据（`e2e_duplex.rs`、`scripts/drill_two_hosts.sh`）都在一台机器上：drill 用两个不同本地地址（理想是 127.0.0.2，macOS 无 lo0 别名时退回主接口地址）与两个独立 data dir，但共享同一内核/网络栈。跨 NAT 打洞、对称 NAT 降级、真实 RTT 分布、真实辅助功能注入下的键鼠手感都没验过。`er-cli acceptance-report` 的"跨网（两物理设备）"一行因此**恒为 SKIPPED**（不接受本机回环证据替代） | 按 `docs/operations/cross-network-acceptance.md` 的两机手册执行：一台 `er-hostd`、一台 `er-control`，先各跑 `er-cli doctor`，再跑直连与强制中继两轮会话，归档 `hostd.log`/`control.log`/`host_report.json`/`drill.json`，并把证据路径写进本条后再关闭 |
| G12 | 中继可达性只能证明"UDP 端口开着"，不能证明"能转发" | `er-cli doctor` 的 `relay_udp` 用 tag=0 发探针，中继对未知 tag 静默丢弃（协议如此），所以无回包是预期行为、判 warn；真正"能转发"目前只有 `er-daemon/tests/e2e_duplex.rs` 的 `forced_relay_carries_video_and_control` 与 drill（若走中继）能证明 | 需要时给 doctor 加 `--relay-tag`/`--relay-slot`，用真实 allocation 做一次双端回环探测 |

## 3. 已修复项（本轮）

* CORS：控制面已允许配置的浏览器来源（默认 Vite 5173），并暴露 X-Request-Id；
* 中继槽位语义：统一为 host=0 / controller=1（er-net 增加 slot 常量）；
* 媒体分片上限：超过 4096 片返回 ER-3009，不再 panic；
* 候选地址：过滤 link-local 与 /64 内重复的隐私地址，最多 8 个；
* Web 设备令牌：/sessions 系列请求改用浏览器设备令牌，401 不触发账号刷新；
* 公钥编码：统一 base64url 无填充（服务端校验格式），解码兼容旧填充格式；
* 中继分配：RelayAllocation 增加 tag，令牌改为 rly1.tag.expires.sig 并校验内嵌 tag；
* 会话选路：候选优先级 + 中继降级 + 中继帧解封装，新增 4 项路径测试；
* 媒体垂直切片：er-daemon 提供 capture→encode→session→decode 阻塞循环与端到端测试。
* 双端闭环（轮次 1）：`crates/er-daemon/tests/e2e_duplex.rs` 用真实 er-server + 两个运行时跑通
  握手→10 帧解码→输入到达→文件 sha256 一致→剪贴板双向；修复了“会话关闭时会话运行器在把
  `End` 帧入队后立即返回、可靠流未发送即退出”导致主机端永远等不到结束的缺陷
  （`er-agent::session` 现在会 flush 后再退出）。
* 主机会话空闲超时（提交 `0dbb2aa`）：`HostRuntimeConfig.idle_timeout`（默认 45s）
  以“最后一次对端事件”为基准，到期结束会话并记录 `idle-timeout: no peer traffic for <ms>`；
  回归用例覆盖“对端进程消失、无 shutdown 信号”的场景。
* 强制中继双端闭环（轮次 2）：`forced_relay_carries_video_and_control` 不给任何直连候选，
  只经真实 `er-server` UDP 中继转发；断言 `PathKind::Relay`、两个槽位绑定、
  ≥5 帧解码、1 条输入控制消息，并读取中继计数器（实测 647 个数据报）防止“测试绕过中继”。
* 真实屏幕采集（轮次 2）：`scripts/verify_real_capture.sh` 先检查屏幕录制权限与 AVFoundation
  设备，再运行 `crates/er-media/tests/real_capture.rs` 中 `#[ignore]` 的 3 秒采集用例；
  本机实测 136 帧、熵 4.1781 bits/byte、7570 种颜色、最大单色占比 0.4542。该脚本还暴露出
  `MacFfmpegCapture` 在消费者停止读取后 `close()` 会与读线程互等的死锁，已修复并加回归测试
  （通道填满后 `close()` 必须在 2 秒内返回）。
* 发行准备（轮次 3）：`deploy/install.sh` 复制二进制并写 0600 配置模板（本机实测，配置权限
  `-rw-------`）；`deploy/systemd/easyremote-host.service` 与 `deploy/launchd/com.easyremote.hostd.plist`
  为模板（plist 过 `plutil -lint`，未 bootstrap；unit 未在 Linux 加载）。**签名与公证未执行**，
  仓库内无证书，步骤写在 `docs/operations/deployment.md` 第 12 节。
* 本机自检 `er-cli doctor`（轮次 3）：屏幕录制/辅助功能走真实 TCC 预检（`CGPreflightScreenCaptureAccess` /
  `CGPreflightPostEventAccess`），ffmpeg 与硬件编码器/采集设备取自真实 `ffmpeg` 输出，STUN 发真实
  binding request（本机映射 103.151.172.151:35564、rtt 64.3 ms），控制面打真实 `/healthz` 与 `/version`，
  中继发真实 UDP 探针。本机实测 7 ok / 1 warn / 0 error（warn = 中继无回包，协议预期），10 项单测覆盖纯逻辑。
* 采集降级（轮次 3）：屏幕权限缺失时主机不再让整个媒体线程失败，而是降级为 synthetic 并把 ER 码写进
  `HostReport.capture_fallback`（`capture_source` 记录实际使用的源），drill 会把该行原样打印。
* 双机演练（轮次 3）：`scripts/drill_two_hosts.sh` 起真实 `er-server`（随机端口 + 随机密钥），
  用两个独立 data dir、两个本地地址（主机 192.168.1.192，控制器 127.0.0.1；127.0.0.2 因缺少 lo0
  别名不可 bind，原因写进报告）跑通一次会话：direct P2P、10 帧解码、rtt 16.12 ms、262144 字节文件
  sha256 一致、剪贴板消息 1 条到达主机。

## 4. 文档级不一致（已在下轮修正计划内）

* ADR-0003 曾引用不存在的 compose 文件（现 deploy/docker-compose.yml 已补齐）；
* er-proto 注释提到不存在的 er-transport crate（实际为 er-net::media_transport）；
* CI 工具链 1.95 / rust-version 1.82 / rust-toolchain stable 三处口径需统一。
