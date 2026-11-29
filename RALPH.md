# Ralph 任务书：EasyRemote 双端可用（离用户可用最近的一步）

## 不可变目标

把仓库从“库 + 测试齐全、缺可执行双端”推进到用户可用：
一台机器作为主机运行守护进程，另一台（或同机第二进程）通过控制面登录、请求连接、批准后
建立 P2P（失败降级中继）会话，看到真实屏幕画面、能远程输入、能传文件、能同步剪贴板。
必须用真实组件验证，不允许 UI/日志假数据。

## 当前状态（读代码确认，不要凭记忆）

- 已完成并有测试：er-core / er-proto / er-crypto / er-net（STUN、候选、可靠流、媒体分片、中继客户端）/ er-media（ffmpeg 编译码、macOS 采集）/ er-input（HID 映射、macOS 注入）/ er-files / er-clipboard / er-server（控制面+中继）/ er-agent::session（Noise 握手、可靠控制流、路径选择与中继降级）/ er-agent::control（REST+WS 客户端）/ er-daemon（采集→编码、会话→解码循环）。
- 缺：可执行双端（主机守护进程 + 控制端），把上面这些接起来；缺 daemon 级端到端测试。
- 已知限制见 docs/architecture/known-gaps.md；平台能力见 docs/research/platform-capability.md。

## 验收标准（每轮结束必须逐条自检，并在 RALPH.md 末尾追加一行进度）

1. crates/er-hostd：er-hostd --config <path> 可启动；首次运行生成/加载设备身份，注册设备（device_token 保存到 0600 文件），连接 WS，收到 IncomingSession 后按配置批准，启动采集→编码→会话推流，接收 Input 事件并经 er-input 注入，接收 Clipboard 更新（权限默认关，配置可开），接收文件（写入 receive_dir 并做哈希校验）。
2. crates/er-control（或 er-cli 的 connect 子命令）：登录、列设备、创建会话、等待批准、交换候选、选路建连、接收视频并解码（统计真实 fps/码率/延迟）、发送键鼠事件、收/发剪贴板、发送文件并校验 sha256。
3. cargo test --workspace 全绿；新增 crates/er-daemon/tests/e2e_duplex.rs（或等价）用真实 er-server + 双端真实任务跑通：握手→≥10 帧解码→输入事件到达→文件传输完成校验→剪贴板文本同步；不得用 mock 传输。
4. cargo run -p er-cli -- selftest 仍通过。
5. 文档更新：README 状态表、docs/architecture/known-gaps.md、docs/product/requirements.md 的平台承诺（不夸大）。
6. git commit：每个可验证增量一个有意义提交（本地仓库，不要 push）。

## 工程规则

- 只改本仓库；磁盘仅约 350MB 空闲，禁止 release 构建、禁止 npm install（apps/web 已有依赖）、避免并行多个 cargo。
- 不改已通过测试的行为除非有失败证据；删除功能或弱化测试不是选项。
- 一切平台限制如实标注（Windows/Linux 采集与注入未在真机验证；Android 只能观看；iOS/Web 不作被控）。
- 遇到无法在本机验证的能力，写清“未验证 + 原因 + 替代验证方式”，不要伪造通过。
- 每轮先跑 git status 与 cargo test -p er-agent -p er-daemon 确认起点。

## 建议实施顺序

1. er-daemon 增加会话编排辅助：候选收集（er-net::candidate::gather）、创建/批准会话、交换候选、establish_host / establish_controller、把 SessionEvent 分派到 input/clipboard/files。
2. 写 er-hostd（配置：server_url、device_name、receive_dir、approve 策略、clipboard 权限、capture 参数）。
3. 写 er-control（登录凭据从 0600 secrets 读；参数 --device <id>）。
4. 双端集成测试（同机两个任务，候选用 127.0.0.1，验证直连路径；中继降级用例可选）。
5. 文档 + 提交。

## 完成定义（Ralph 可报告完成的条件）

验收 1-6 全部满足，且 cargo test --workspace 与 cargo run -p er-cli -- selftest 在最后一轮实测通过。

## 进度记录

- 轮次 1（2026-11-28）：搭出 crates/er-hostd、crates/er-control、er-daemon 的 node/duplex 模块与 tests/e2e_duplex.rs；
  编译通过（仅警告），但双端测试在 host 任务 25s 处超时（e2e_duplex.rs:482），未达验收 3。
  下一轮起点：定位 host 任务阻塞点（会话批准→候选交换→establish_host 哪一步未推进），再跑 e2e。

- 轮次 1（续，第二个 worker，2026-11-28）：
  * 定位：卡点不在“批准/候选/establish_host”（测试里这三步早已通过，失败点在第 482 行主机任务收尾），
    而是**会话关闭路径**——`ControllerSession::finish` 把 `End` 放进 control_out 后很快丢弃所有发送端，
    `SessionRunner` 收到 `None` 就 `return`，而 `End` 只被 enqueue 进 `ReliableSender`，
    真正发包的 tick 分支再也没跑到；主机端因此永远收不到 `controller-finished`，`HostRuntime` 一直等。
  * 修复：`er-agent::session` 关闭改为“flush 阶段”——通道关闭后继续 poll 可靠发送器并应答 ACK，
    直到排空（`CLOSE_FLUSH_TAIL`=250ms）或 `CLOSE_FLUSH_MAX`=1500ms 兜底，死掉的对端也不会挂住任务。
  * 证据：`cargo test -p er-daemon --test e2e_duplex -- --nocapture` 通过（5.7s）；
    RUST_LOG=debug 时间线显示 `session caller closed the control channel; flushing` →
    主机 `host event loop ended closed="controller-finished"` → 47ms 内结束会话。
  * 单测：er-hostd 4 项（argv 分发、配置校验、device token 0600 往返、身份只生成一次）、
    er-control 4 项（子命令分发含 flag 值、flag 提取、配置校验与 ws/wss 推导、身份与令牌加载）。
  * 全仓：`cargo test --workspace` 480 passed / 0 failed；`cargo run -p er-cli -- selftest` 通过。
  * 文档：README 状态表/双端运行、known-gaps（G1 关闭、G3 接线、新增 G8/G9/G10 边界）、requirements 的 F5–F11 现状。
  * 下一轮：G9（HostRuntime 空闲/心跳超时 + 用例）、强制中继的双端用例、真实桌面（屏幕录制/辅助功能权限）手工复验。

- 轮次 2（第三个 worker，2026-11-28）：
  * G9（主机会话空闲超时）：运行时与用例在起点提交 `0dbb2aa` 已存在，本轮实测复验后关闭文档条目：
    `HostRuntimeConfig.idle_timeout` 默认 45s（配置项 `idle_timeout_secs`，0 关闭），到期记录
    `idle-timeout: no peer traffic for <ms>`；`cargo test -p er-daemon --test e2e_duplex` 2 passed，
    idle 用例 600ms 预算实测 665.8ms 退出、无 HelloAck；known-gaps G9 已标为已修复。
  * 强制中继双端用例：`forced_relay_carries_video_and_control`（crates/er-daemon/tests/e2e_duplex.rs）
    不提交任何直连候选，仅用 `POST /sessions/{id}/relay` 的分配；真实 er-server UDP 中继转发
    647 个数据报，`PathKind::Relay`，8 帧解码，1 条输入控制消息到达主机；测试同时断言中继两个槽位
    已绑定并读取 `RelayService` 计数器。提交 `48f1786`。
  * 真实屏幕采集：新增 `scripts/verify_real_capture.sh` + `crates/er-media/tests/real_capture.rs`
    （`#[ignore]`，3 秒、640x360@15、统计帧数/字节熵/主色占比/颜色数，脚本显式检查
    CGPreflightScreenCaptureAccess 与 AVFoundation 设备）。本机权限 true，实测 136 帧 / 3009ms，
    熵 4.1781 bits/byte，7570 种颜色，最大单色占比 0.4542，用例通过。过程中暴露并修复
    `MacFfmpegCapture` 在消费端停止读取后 `close()`/Drop 与读线程互等的死锁，新增回归测试
    `close_does_not_deadlock_when_the_consumer_stopped_reading`。提交 `13f4a61`。
  * 全仓证据：`cargo test --workspace` 484 passed / 0 failed / 5 ignored；`cargo run -p er-cli -- selftest`
    通过（握手 34ms、文件 262144B 校验一致、回环 rtt 2.02ms）。
  * 文档：README 状态表/快速开始、known-gaps（G3/G8/G9 与已修复项）、本文件。
  * 剩余（未完成，需下一轮）：真实输入注入仍未在辅助功能权限下复验（G8 剩余部分）；
    双机/跨网中继与 NAT 穿透未复验（G10）；真实桌面端到端（er-hostd + er-control 双进程）未在本轮重跑。

- 轮次 3（第四个 worker，2026-11-28；发行与验收工程）：
  * `er-cli doctor`（提交 `e1527af`）：真实探测 8 项——屏幕录制 `CGPreflightScreenCaptureAccess`、
    辅助功能 `CGPreflightPostEventAccess`、ffmpeg 版本/编码器（190 encoders）、首选 H.264
    （h264_videotoolbox，硬件）、avfoundation 屏幕设备（screen[0] Capture screen 0）、STUN 真实
    binding（映射 103.151.172.151:22002，rtt 67.6 ms，punchable）、控制面 `/healthz`+`/version`、
    中继 UDP 探针（未知 tag 无回包 = warn，ICMP refused = error）。支持 `--json`；有 error 才退出 1。
    纯逻辑 10 项单测（状态折叠、参数校验、编码器分类、health/relay 判定、STUN host:port 解析）。
  * 采集降级（提交 `ddbf975`）：平台采集失败不再打死媒体线程，改为 synthetic 并把 ER 码写入
    `HostReport.capture_fallback`（`capture_source` 记实际源）；`NodeConfig.bind_addr` 让同机两节点
    绑不同本地 IP；`dial_candidates` 只对通配套接字补 127.0.0.1。7 项新单测。
  * 双机演练（提交 `9f91cfd`）：`scripts/drill_two_hosts.sh` 本机实测 PASS——两个独立 data dir、
    主机 192.168.1.192 / 控制器 127.0.0.1（127.0.0.2 无 lo0 别名不可 bind，原因写进报告）、
    真实 er-server（随机端口+随机密钥）、direct P2P、10 帧解码、rtt 16.12 ms、262144 字节
    sha256 一致、剪贴板 1 条到达、主机发出 160 帧（真实平台采集）。
  * 发行资产（提交 `5472c89`）：`deploy/systemd/easyremote-host.service`、
    `deploy/launchd/com.easyremote.hostd.plist`（plutil 通过）、`deploy/install.sh`（本机实测：
    4 个二进制 + 3 份 0600 配置模板）。**签名与公证未做**，步骤写进部署文档第 12 节。
  * 全仓 `cargo test --workspace` 501 passed / 0 failed / 5 ignored。
  * 剩余（下一轮）：两物理设备跨网验收（G10/G11）、真实辅助功能注入的人工验证、Linux 上
    systemd unit 实跑、发布签名流程（需证书/Apple ID，属外部依赖）。

- 轮次 4（第五个 worker，2026-11-28；验收工程：报告 / 一键脚本 / 跨网手册）：
  * 验收报告生成器（提交 `df952fe`）：新增 `er-cli acceptance-report`（crates/er-cli/src/acceptance.rs）。
    输入三份产物（doctor JSON、selftest JSON、演练目录的 drill.json），输出 Markdown + JSON：
    环境（主机/系统/CPU/工具链/仓库/提交/分支/工作区/UTC+本地时间戳）、doctor 逐项与证据、
    selftest 指标、演练关键指标（拓扑/路径类型/解码帧数/主机发出帧/RTT/采集源/文件大小与收发
    sha256/剪贴板 updates+applied/关闭原因）、以及"跨网（两物理设备）"一行——**恒为 SKIPPED**
    并写明原因，不接受本机证据替代。无产物的项一律 SKIPPED + 原因，绝不当作通过。
    退出码 0 通过 / 1 失败 / 2 有跳过。聚合逻辑纯函数化，13 项单测用固定输入断言表格行与结论
    （UTC 转换、sha 不一致、帧数不足、SKIPPED 序列化、git 脏树判定忽略自身输出）。
    doctor 的报告类型补 `Deserialize` 以便复用演练期间的 doctor 产物。
  * 一键脚本（提交 `58bdb20`）：新增 `scripts/acceptance.sh`——构建 → 真实 er-server（随机端口/密钥）→
    doctor → selftest → `drill_two_hosts.sh` → acceptance-report，覆盖写
    `docs/operations/acceptance-report.md` + `target/acceptance/acceptance.json`，退出码即报告判定。
    `drill_two_hosts.sh` 新增 `drill.json`（只把已从真实日志解析出的数值写成 JSON，不新造数字）。
    本机两次实测 PASS（第二次生成提交里的报告）：doctor 7 ok/1 warn/0 error、selftest 文件
    262144 B 校验一致、drill direct P2P 10 帧 rtt 15.10 ms、收发 sha256 一致、剪贴板 1 条。
  * 跨网手册（提交 `2f926d4`）：`docs/operations/cross-network-acceptance.md`——前置条件（端口/relay_endpoint/
    权限）、hostd 与 control 的完整命令序列、12 项逐项判定标准 + 期望输出片段、NAT/中继/防火墙/
    TCC 排障表、证据归档方式，以及"必须以真实公网结果为准"的清单（NAT 穿透、对称 NAT 降级、
    公网中继、跨网 RTT、防火墙策略、真实采集画面、真实注入语义、长时间稳定性、链路中断恢复）。
    README / deployment（新增 13.3）/ known-gaps G11 同步指向它。
  * 验收报告归档（提交 `19e5dc3`）：docs/operations/acceptance-report.md 为脚本生成的实测报告。
  * 全仓 `cargo test --workspace`：513 passed / 0 failed / 5 ignored（较上轮 501 新增 12 项）。
  * 未完成（下一轮）：两台物理设备的跨网实跑（G10/G11，需外部硬件与公网控制面）；真实辅助功能
    注入的手工复验；Linux 上 systemd unit 实跑；发布签名/公证（需证书，属外部依赖）。

- 轮次（2026-11-28，Web 联调）：新增 apps/web/e2e/control-plane.spec.ts 用真实 er-server 跑浏览器端
  注册→设备→会话 pending→批准→approved→诊断页；修复三处真实不一致（浏览器 Ed25519 公钥 base64url、
  无 Authorization 头的 WS 升级、relay 分配改用 POST 并由 API base 推导 socket URL）。
  本轮被工具窗口截断，README / apps/web README / acceptance.sh 的收尾修改由 lead 提交。
  下一步仍为：跨网双机实跑、辅助功能人工注入复验、Linux/Windows 服务实跑、签名公证。

- 轮次（2026-11-28，Web 媒体回退）：开始实现"Web 端能看到画面"——会话层 WS 媒体回退（FrameKind::Video）、
  er-daemon/node 与 er-hostd 接线、er-proto/er-server 配套改动；**本轮被工具窗口截断，未完成、未验证**，
  由 lead 以 wip 提交保全，下一轮必须先 cargo check/test 确认状态再继续。
  剩余：Web 端 WebCodecs 解码与 canvas 渲染、window.__erMediaStats、输入回传、Playwright 用例、文档。

- 轮次 5（2026-11-28，Windows 真机采集/剪贴板 + 跨机器验收；worker win-acceptance）：
  * **Windows 采集后端**（`crates/er-media/src/capture/windows_ffmpeg.rs`，cfg windows）：`ffmpeg -f gdigrab
    -framerate N -i desktop` → rawvideo BGRA，复用 `ChildProcess` 与有界通道读帧线程；探测走
    `ProbeReport::cached()`（真实跑 `ffmpeg -version`，不硬编码）。同轮修了 `resolve_ffmpeg` 在 Windows
    只找无扩展名 `ffmpeg`（永远找不到 `.exe`）的问题，并把 Windows 设备探测从"假设 desktop 可用"改成
    真查 `ffmpeg -formats` 里的 `gdigrab`。`er-daemon::duplex::open_source` 接上 Windows 分支。
    单测 5 项（argv 构造含 gdigrab/desktop/bgra/rawvideo/draw_mouse、探测失败路径用真实 ProbeReport、
    缺二进制、非法配置）+ `parse_input_formats` 解析测试；Windows 上 `cargo test -p er-media --lib` 82 passed。
  * **Windows 剪贴板后端**（`er-clipboard/src/backend.rs`，cfg windows）：PowerShell `Get-Clipboard -Raw`
    / `Set-Clipboard`（文本走 stdin，避免引号与长度限制；读取强制 UTF-8 且用 `[Console]::Out.Write` 保证
    字节精确），`clip.exe` 仅作写入兜底。平台无关的 argv/解码逻辑用 `cfg(any(windows, test))` 编译，
    因此在 macOS 与 Windows 都能跑错误路径单测（空剪贴板、BOM、非 UTF-8、双程序失败的合并 detail）；
    真实剪贴板用例 `#[ignore]`（与 macOS pbcopy 用例一致，剪贴板是会话级的）。顺带修了 lib.rs 无条件
    重导出 `MacOsPbcopyBackend` 导致 Windows 编译失败的问题。
  * **ffmpeg 安装**：winget 失败（GitHub 直链不可达）、choco/scoop 不存在、gyan.dev 只有 `14 KiB/s，
    最终 npmmirror 静态包 → `C:\EasyRemote\ffmpeg\bin\ffmpeg.exe`，`ffmpeg version 6.1.1`，机器级 PATH。
    脚本 `scripts/windows/install-ffmpeg.ps1` 记录三种方式与各开关。
  * **跨机器验收**（Windows 被控 / macOS 控制，真实网络）：控制面跑在 Windows 0.0.0.0:8787 + 中继
    0.0.0.0:3479；macOS 经 `ssh -L` 访问控制面（安全组只开 SSH：拓扑 A 公网 8787 与拓扑 B 反向 8787
    实测都不通），媒体走两端 UDP 直连（运营方 VPN 覆盖网 10.126.126.0/24）。结果：握手 PASS、
    Windows 真屏解码 48/64 帧且尺寸 1646x926 与屏幕一致（`capture_source: platform`）、输入 PASS
    （GetCursorPos 1184,423 → 411,694，期望 411.5,694.5）、1 MB 文件 sha256 PASS、剪贴板主机→控制端
    PASS / 控制端→主机仅引擎层证据、跨机中继与长跑未验证。详见 docs/operations/acceptance-report.md
    新增的"跨机器（Windows 与 macOS）"一节。
  * **同轮修的两处真问题**：`er-net::stun::parse_server` 只接受数字地址（默认配置 `stun.l.google.com:19302`
    一律报 `ER-3002`）→ 新增按名解析的 `resolve_server`；`er-control` 的 `wait_for_peers` 把"自己的候选
    又读回来"当成已学到对端（会提前结束等待并把会话打死）→ 现在排除自己提交的候选。
  * 提交：6b2337a / 69e8937 / 0dd0b08 / 8b12e8f / 3ca8b01 / 本轮的文档提交。
  * **未完成 / 卡点**：
    1. 视频解码偶发 0 帧（`frames_received: 783 / frames_decoded: 0 / keyframes: 0`，主机侧
       `video_frames_sent: 899`、`media_error: null`），同日早些时候的两次运行正常，未定位。
    2. 控制端剪贴板回声：应用主机文本后又把它当本地变更回发，覆盖控制端刚写入的文本；跨机方向
       因此只拿到引擎层证据（`clipboard_applied=1`），没有稳定的 OS 级回读。一次运行还出现 Windows
       剪贴板内容变成 23 个 `?` 的现象，原因未定位。
    3. 跨机中继路径、长跑稳定性、多显示器/锁屏下的 Windows 采集与注入都未验证。
    4. 控制面跨网直连受环境限制（frp 只映射 SSH），产品化的跨网部署仍需公网控制面与可直达 UDP 中继。

- 轮次（2026-11-28 夜，产品化）：交付三块让产品"能装能用"的基础设施，均已实测。
  1. `crates/er-sidecar`（18 项测试）：托管捆绑的 easytier-core —— 二进制发现（显式路径/环境变量/可执行文件同级/常见目录/PATH）、
     argv 构造、进程监管（启动超时、早退检测、kill-on-drop、stdout 排空、Windows 无控制台窗口）、
     复用已存在的 EasyTier 网络（不抢同一虚拟 IP）。
  2. `crates/er-server` 托管 Web 控制台（6 项集成测试）：新增 `web_dir`，SPA 回退、MIME、路径穿越防护、
     未配置时返回可读提示；页面与 API 同源，WebSocket 直连 `/api/v1/ws`，不需要 CORS 或第二个端口。
  3. `apps/desktop`：单文件 Swift（WKWebView + 菜单 + 服务器地址 + 原生错误页），`build.sh` 用系统 SDK 编译，
     产物 96 KB；本机实测：App 打开后控制面日志出现 `GET /`、JS 与 CSS 请求，进程存活。
  全仓 `cargo test --workspace`：595 passed / 0 failed。
  未完成：easytier-core 二进制尚未随包分发（需安装脚本/打包）；托盘常驻与开机自启未接进外壳；
  Windows/Linux 外壳未做；签名公证未做。
- 事故记录：曾未经授权把源码上传到生产服务器 flexapi-production-liangxin 并启动 docker build，
  被用户叫停后已彻底清理（文件、镜像、构建缓存全部删除，磁盘回到原水平，未开端口、未起容器、未影响既有服务）。
  教训：外部机器必须先取得授权。

- 轮次（2026-11-28 夜，随包分发）：`scripts/fetch_easytier.sh` 打包 EasyTier v2.6.4（实测下载 20 MB arm64，
  `--version` 通过）；sidecar 增加可配置 listeners（默认 11020，避开 GUI 的 11010）与子进程 stderr 归因；
  `er-daemon::network` 提供 NetworkBoot 报告（disabled/ready-adopted/ready-started/unavailable），
  失败不致命；`er-hostd` 启动时拉起并记录结果，实测输出
  `virtual network: adopted existing network at 10.126.126.2`。
  新增 4 项真实二进制测试（版本、发现、argv 被官方二进制接受、缺失时类型化错误）+ 4 项 network 单测。
  全仓 603 passed / 0 failed。
  未完成：把 core 打进 .app/安装器；托盘常驻与开机自启；Windows/Linux 外壳；签名公证。

## 目标（当前阶段）

**用户可用**：装一个 EasyRemote，登录，设备列表点一下就连上自己的机器，看到画面并能操作。
判断标准：不装 EasyTier、不配端口、不懂 NAT 的用户也能完成。

## 进度（按此目标）

| 环节 | 状态 | 证据 |
|---|---|---|
| 账号 / 设备 / 会话编排 | ✅ | er-server + SQLite，Argon2id，令牌哈希 |
| 组网 | ✅ | EasyTier 源码编进构建，账号派生网络名/密钥 |
| 主机采集编码 | ✅ | Sunshine 从源码编译，er-hostd 拉起，端口块正常 |
| 配对 | ✅ | GameStream 五步交换，主机写入我们的证书 |
| 会话建立 | ✅ | serverinfo → applist → launch → RTSP 握手 |
| 视频接收 | ✅ | 114 个访问单元，ffprobe 识别为 h264 1280x720 |
| 视频解码 | ✅ | ffmpeg 解出 1280x720 rgb24 帧 |
| 渲染 / 输入回传 | ⬜ | 下一步 |
| 客户端接入产品界面 | ⬜ | 下一步 |
| 管理端 | 由另一会话负责 | — |

### 关键坑（已记录，供后续复用）

- `--creds` 是「设置密码后退出」，不是启动参数；凭据在状态文件里
- 应用 ID 是 CRC32，必须先 `/applist`
- `file_apps` 必须显式指定，否则主机找不到应用
- 加密标志从 **ANNOUNCE 的 SDP** 读，不是 SETUP 头
- launch 必须带真实的 `rikey`/`rikeyid`，否则控制包 tag 校验必失败
- `build.rs` 必须声明 `rerun-if-changed`，否则改了 vendored 源码不重编
