# EasyRemote

跨平台远程桌面与游戏串流平台：设备发现、P2P/中继连接、屏幕与音频串流、键鼠/触摸/手柄控制、
文件传输、剪贴板同步、连接质量诊断。

本项目不是 EasyTier / Sunshine / Moonlight 的界面拼装：网络、会话、密钥、文件与剪贴板
都是本仓库自己的实现，编解码通过独立进程适配器接入，未来可替换为原生实现。

## 当前状态（以代码与测试为准）

| 能力 | 状态 | 证据 |
|---|---|---|
| 统一错误码 / ID / 配置 / 日志 | 已实现 | `crates/er-core`，19 项测试 |
| 线协议（REST/WS/对端/媒体/文件/输入/剪贴板） | 已实现 | `crates/er-proto`，45 项测试 |
| 设备身份、Noise 握手、记录层、票据、配对码、密钥存储 | 已实现 | `crates/er-crypto`，44 项测试 |
| STUN、候选收集、路径健康、质量评分、中继客户端、可靠字节流、媒体分片/NACK/码率控制 | 已实现 | `crates/er-net`，42 项测试 |
| 控制面：账号、设备、配对、会话、信令、UDP 中继、SQLite、审计 | 已实现 | `crates/er-server`，68 项测试（含浏览器经 Hello 认证的 WS 升级、标准/URL-safe 两种 base64 设备公钥） |
| 采集/编码/解码（ffmpeg 进程适配，macOS avfoundation + Windows gdigrab） | 已实现（macOS/Windows 真机验证） | `crates/er-media`；macOS：`scripts/verify_real_capture.sh` 实抓 136 帧、帧熵 4.1781；Windows：真实桌面 gdigrab，跨机器会话解码 48/64 帧、尺寸 1646x926 与 Windows 屏幕一致（`docs/operations/acceptance-report.md` 跨机器一节） |
| 输入映射与注入（macOS CGEventPost + Windows SendInput） | macOS/Windows 真机验证；Linux 未验证 | `crates/er-input`，49 项测试；Windows 实测：控制端 `--pointer 0.25,0.75` → `GetCursorPos` 从 1184,423 变到 411,694（期望 411.5,694.5） |
| 文件传输（断点续传、哈希校验、路径沙箱、冲突策略） | 已实现 | `crates/er-files`，62 项测试 |
| 剪贴板同步（文本、双向、回声抑制、权限） | 已实现（macOS pbcopy / Windows PowerShell 后端） | `crates/er-clipboard`，29 项测试 + 1 项 `#[ignore]` 真实剪贴板用例；Windows 跨机器实测：主机→控制端文本落到 macOS 剪贴板（`pbpaste` 回读一致），控制端→主机经引擎写入（主机报告 `clipboard_applied=1`） |
| 端到端会话（握手→输入→剪贴板→视频→文件） | 已实现 | `crates/er-agent/tests/session_e2e.rs` |
| 主机守护进程 `er-hostd`（注册→批准→候选→建连→采集推流→注入→收文件） | 已实现（同机双进程验证） | `crates/er-hostd`，配置/身份/令牌单测 4 项 |
| 控制端 `er-control`（登录→建会话→等批准→选路→解码统计→输入/剪贴板/文件） | 已实现（同机双进程验证） | `crates/er-control`，命令分发/配置/身份单测 4 项 |
| 双端集成测试（真实 er-server + 两端 runtime，不 mock 传输） | 已实现 | `crates/er-daemon/tests/e2e_duplex.rs`：直连（握手→10 帧解码→输入→文件 sha256→剪贴板）、强制中继（零直连候选，647 个中继数据报→8 帧→1 输入）、对端静默时的主机会话空闲超时 |
| 本机自检 `er-cli doctor`（权限 / 编码器 / 采集设备 / STUN / 控制面 / 中继） | 已实现 | 真实 API：`CGPreflightScreenCaptureAccess`、`CGPreflightPostEventAccess`、`ffmpeg` 探测、RFC 5389 binding、`/healthz`+`/version`、UDP 探针；本机实测 7 ok / 1 warn / 0 error，10 项单测 |
| 双机演练脚本（两个独立 data dir + 两个本地地址 + 真实控制面） | 已实现（同机双进程，本机实测 PASS） | `scripts/drill_two_hosts.sh`：direct P2P、10 帧解码、rtt 16.12 ms、文件 sha256 一致、剪贴板 1 条；跨物理设备未验（known-gaps G10/G11） |
| 验收报告 `er-cli acceptance-report` + `scripts/acceptance.sh` | 已实现（本机实测 PASS，报告已生成） | 聚合 doctor 逐项、selftest、双机演练（路径类型/帧数/RTT/sha256/剪贴板）、当前 commit 与机器信息，输出 `docs/operations/acceptance-report.md` + JSON；无产物项标 SKIPPED 并写原因，跨网项恒为 SKIPPED（需两台物理设备）；12 项纯聚合单测 |
| 发行资产（systemd unit / launchd plist / install.sh） | 模板已提供，签名未做 | `deploy/`；见 `docs/operations/deployment.md` 第 12 节（签名与公证**未执行**） |
| Web 控制台（设备、会话、文件、诊断、设置） | 已实现，已与真实控制面端到端联调 | `apps/web`，58 项 vitest + 3 项 Playwright：冒烟 + **真实 er-server 端到端**（UI 注册账号 → WebCrypto Ed25519 注册 Web 设备 → 列表出现两台设备 → 建会话 pending → 主机经 API 批准 → 页面 approved → 诊断页显示真实候选/中继/RTT，媒体指标保持破折号）；截图在 `apps/web/test-results/` |
| macOS 桌面外壳（原生窗口套 Web 控制台） | 已实现，本机实测可打开并加载 | `apps/desktop`，96 KB，`swiftc` 直接编译；菜单/服务器地址/原生错误页 |
| EasyTier sidecar 托管（用户无需手动组网） | 已实现，22 项测试 + 真实二进制验证 | `crates/er-sidecar`：二进制发现、进程监管、复用已有网络、stderr 归因；`scripts/fetch_easytier.sh` 打包 v2.6.4（实测 20 MB arm64） |
| 控制面托管 Web 控制台（同源，无 CORS） | 已实现，6 项集成测试 | `crates/er-server` 的 `web_dir` + SPA 回退 + 路径穿越防护 |
| Windows/Linux 桌面外壳、移动端外壳 | 未实现（计划） | 见 `docs/product/requirements.md` |

> 全仓 `cargo test --workspace` 共 517 项通过、0 失败、5 项忽略（平台/权限相关）；Web 端 58 项
> vitest 与 3 项 Playwright（含真实控制面端到端）通过。
> 未在本机验证的能力（Windows/Linux 注入、iOS 解码、Android 主机）在文档与代码注释中均已标注，
> 不作为已交付能力。双端 e2e 的直连与强制中继都走真实控制面与真实 UDP 中继；自动化用例的采集
> 仍是合成帧源、注入是记录式后端（见 `docs/architecture/known-gaps.md` G8），真实采集由
> `scripts/verify_real_capture.sh` 单独验证；编解码、Noise 握手、可靠流、文件与剪贴板均为真实实现。

### 平台能力矩阵（实测结论）

下表区分"代码存在"、"在本仓库自动化测试里跑过"和"在两台真机上跑过"。

| 平台 | 采集 | 输入注入 | 剪贴板 | 证据 |
|---|---|---|---|---|
| macOS（被控） | ✅ avfoundation，真机 | ✅ CGEventPost，真机（需辅助功能权限） | ✅ pbcopy/pbpaste | `scripts/verify_real_capture.sh`、`er-cli doctor`、双机演练 |
| Windows（被控） | ✅ gdigrab，真机（2026-11-28，Windows 11 26200，ffmpeg 6.1.1） | ✅ SendInput，真机（光标落到指令坐标） | ✅ PowerShell Get-Clipboard/Set-Clipboard（clip.exe 兜底），真机 | `docs/operations/acceptance-report.md` 跨机器一节；`cargo test -p er-media -p er-clipboard --lib` 在 Windows 上 82+29 项通过 |
| Linux（被控） | ⚠️ 只有 x11grab 探测与代码路径，未在真机验证 | ⚠️ uinput 代码存在，未验证 | ❌ 无后端（`UnsupportedBackend`） | 未验证，不作为已交付能力 |

> Windows 采集/输入/剪贴板的"✅"仅指上述那次真机实测（单机、单显示器、DPI 175%、1646x926）。
> 多显示器、锁屏/切换用户、远程桌面会话中的行为仍未验证，见 `docs/architecture/known-gaps.md`。

## 架构一览

```
                 ┌───────────── 控制面 (HTTPS + WebSocket) ─────────────┐
  账号/设备/配对 │  er-server: auth · devices · pairing · sessions · ws   │
  会话授权/候选  │  SQLite · 审计日志 · UDP 中继 (opaque relay)           │
                 └───────────────┬───────────────────────┬──────────────┘
                                 │ 信令(候选/票据)        │ 中继(密文)
   控制端 (er-agent) ◄──────────┴───────────────────────┴──────────► 主机端 (er-agent)
        │  UDP: Noise 握手 → AEAD 控制流(可靠) + 视频/音频分片(不重传)   │
        │  ───────────────────────────────────────────────────────────► │
        │  er-input 注入 ← er-media 采集 → ffmpeg 编码 → 分片/NACK       │
        │  er-files / er-clipboard 在会话帧上运行，权限逐会话授予        │
```

控制面只做认证、设备与授权；音视频走 P2P UDP，直连失败时由中继转发密文，
中继没有会话密钥，无法读取屏幕、文件或剪贴板内容。

## 仓库结构

```
crates/
  er-core        id / 错误码 / 配置 / 日志 / 版本
  er-proto       REST·WS·对端·媒体·文件·输入·剪贴板 线协议
  er-crypto      Ed25519 身份、Noise XX、AEAD 记录层、票据、配对码、密钥文件
  er-net         STUN、候选、路径健康、质量评分、可靠字节流、媒体传输、中继
  er-media       采集/编码/解码（ffmpeg 子进程适配 + macOS 采集）
  er-input       HID→平台键码映射、多屏几何、限速、注入后端
  er-files       可续传文件传输（发送/接收/日志/校验/沙箱）
  er-clipboard   文本剪贴板同步引擎 + 平台后端
  er-server      控制面 + 中继（axum + SQLite）
  er-agent       会话编排（握手、可靠控制流、媒体、输入/文件/剪贴板接入）
  er-daemon      双端运行时：采集→编码→会话（主机）、解码统计（控制端）、节点公共逻辑
  er-hostd       主机守护进程可执行文件（`--config <path>`）
  er-control     控制端可执行文件（`devices` / `connect --device <id|name>`）
  er-cli         命令行客户端与诊断工具
apps/web         Web / 桌面控制台（Vite + React + TS）
crates/er-agent/tests/session_e2e.rs   会话层集成测试
crates/er-daemon/tests/e2e_duplex.rs   双端集成测试（真实控制面 + 两个运行时）
deploy/          Docker Compose、示例配置、systemd unit、launchd plist、install.sh
docs/            research / architecture / product / operations
```

## 快速开始

前置：Rust stable、Node 20+、ffmpeg（macOS: brew install ffmpeg）。

```bash
# 1. 全量测试
cargo test --workspace

# 2. 本机自检（真实权限/编码器/STUN/控制面/中继；有 error 时退出码 1）
cargo run -p er-cli -- doctor --json

# 3. 真实屏幕采集复验（macOS，需要屏幕录制权限；自动化用例标 #[ignore]）
./scripts/verify_real_capture.sh

# 4. 双机演练（真实 er-server + 两个独立 data dir + 两个本地地址，自动打印诊断摘要）
./scripts/drill_two_hosts.sh

# 4b. 一条命令跑完本机验收（doctor → selftest → 双机演练 → Web 联调 → 报告）
#     覆盖写 docs/operations/acceptance-report.md，JSON 落在 target/acceptance/；
#     任一项失败即非零退出（1 失败 / 2 有跳过）；--no-web 可跳过 Web 一步，
#     缺 node/npm/node_modules/Chrome 时该步标 skipped 并说明
./scripts/acceptance.sh

# 5. 启动控制面
cargo run -p er-server -- --config deploy/server.example.json
curl -s localhost:8787/api/v1/healthz

# 6. Web 控制台
cd apps/web && npm ci && npm run dev   # http://127.0.0.1:5173
#    端到端联调（自带临时库+随机端口的真实 er-server，需先 cargo build -p er-server）
cd apps/web && npx playwright test

# 7. 网络诊断（真实 STUN 与候选收集）与自检
cargo run -p er-cli -- diagnose
cargo run -p er-cli -- selftest

# 8. 本机安装（复制二进制 + 0600 配置模板；不签名）
./deploy/install.sh --prefix "$HOME/.local"
```

## 双端运行（同一台机器或两台机器）

两个节点使用同一账号；主机端首次运行会生成设备身份（`identity.json`）并注册设备，
把一次性 device token 写入 `device.json`（0600）。删除 `device.json` 即重新注册。

```bash
# 主机：打印配置模板，改 server_url / email / password / receive_dir 后启动
cargo run -p er-hostd -- --print-config > /tmp/hostd.json
cargo run -p er-hostd -- --config /tmp/hostd.json

# 控制端：列设备，然后连接（--duration/--type/--clipboard/--send-file 可选）
cargo run -p er-control -- --config /tmp/control.json devices
cargo run -p er-control -- --config /tmp/control.json connect --device host-name
```

主机的批准策略来自配置（`auto_approve`）；剪贴板默认只读，远端写入需
`clipboard_allow_remote_write = true`。两个节点在同一台机器上时用配置项 `bind_addr`
把它们钉到不同的本地 IP（演练脚本就是这么做的，否则两个进程可能抢同一个套接字）。
上线前先各跑一次 `er-cli doctor`：它会真实检查屏幕录制/辅助功能权限、ffmpeg 与硬件编码器、
采集设备、STUN 映射、控制面 `/healthz`+`/version` 与中继 UDP 可达性。

双端集成测试（真实控制面 + 两个运行时）：

```bash
cargo test -p er-daemon --test e2e_duplex -- --nocapture
```

## 安全模型（摘要）

* 设备身份 = Ed25519 签名密钥 + X25519 静态密钥，本地 0600 文件保存；
* 每次会话由控制面签发短时票据，票据摘要作为 Noise XX 的 prologue，未授权会话无法完成握手；
* 会话密钥由握手哈希 + 票据经 HKDF-SHA256 派生；控制流用显式递增计数器，
  媒体用序号 + 1024 位重放窗口；视频与音频使用不同 nonce 前缀；
* 文件接收端做路径沙箱、原子重命名与整文件 SHA-256 校验；
* 剪贴板默认只读，远端写入需显式授权；
* 中继只转发密文，日志脱敏，密钥不出现在日志中。

详见 `docs/architecture/security.md` 与 `docs/architecture/decisions/`。

## 已知限制

* macOS 屏幕采集依赖屏幕录制权限；输入注入依赖辅助功能权限（缺失映射 ER-5001 / ER-8001）；
  采集失败时主机会降级为 synthetic 并把原因写进会话报告（`capture_fallback`），不会谎报真实采集；
* **跨机器真人验收仍未完成**：所有双端证据都在一台机器上（不同地址/数据目录），需要两台物理设备
  复验 NAT 穿透、跨网中继与真实注入手感（known-gaps G10/G11）；`er-cli acceptance-report` 的
  跨网一行因此恒为 SKIPPED，两机操作与判定标准见 `docs/operations/cross-network-acceptance.md`；
* 发行资产（systemd/launchd/install.sh）只是模板与复制脚本：**未签名、未公证**；
* 编码/解码当前通过 ffmpeg 子进程（VideoToolbox/libx264），改码率会重启编码进程；
* Windows/Linux 的采集与注入后端代码路径已写但未在本机验证；
* Android 作为被控端只能观看（系统不向普通应用开放输入注入），iOS/Web 不作为被控端；
* 桌面外壳只有 macOS（Windows/Linux 待补）；托盘常驻、开机自启、签名公证仍未做；
* EasyTier sidecar 已能托管进程并提供打包脚本，但 `easytier-core` 二进制不入仓库（20 MB），
  安装时需要跑一次 `scripts/fetch_easytier.sh`；打包进 .app/安装器尚未做；
* sidecar 默认监听 11020，避开 EasyTier GUI 的 11010；如果用户已装 GUI，daemon 会直接复用其网络；
* EasyTier / Sunshine / Moonlight 的复用策略见 ADR-0007（V1 未嵌入，网络与串流为本仓库实现）。

## 文档

* 竞品与平台能力：`docs/research/`
* 架构：`docs/architecture/`（决策记录在 `decisions/`）
* 需求基线：`docs/product/requirements.md`
* 部署运维：`docs/operations/deployment.md`
* 验收：`docs/operations/acceptance-report.md`（`scripts/acceptance.sh` 覆盖生成，不要手改）
* 两物理设备跨网验收手册：`docs/operations/cross-network-acceptance.md`（NAT/中继/防火墙排障 +
  必须以真实公网结果为准的结论清单）

## 许可

Apache-2.0（本仓库代码）。第三方项目与编解码器许可边界见 ADR-0007。
