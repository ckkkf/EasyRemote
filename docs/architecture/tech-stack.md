# 技术栈规范（2026-11-29）

> 本文件是**技术选型的唯一清单**：用什么、什么版本、什么不能碰。
> 与 [requirements.md](../product/requirements.md) 的分工：那边说"做什么"，这边说"用什么做"。
> 数据层与多实例：[ADR-0011](decisions/0011-data-layer-multi-instance.md)；
> 客户端信任模型：[ADR-0012](decisions/0012-client-hardening.md)；
> 上游二开边界：[ADR-0009](decisions/0009-fork-upstream-stack.md)。
>
> 核实基准：2026-11-29 工作树。版本号取自 `Cargo.lock`、`package.json`、`CMakeLists.txt`、`ci.yml`。

## 0. 六条原则

1. **不自研优先**：网络、采集、编码、串流、解码、输入注入一律来自上游源码。
2. **上游只能从源码构建**：`third_party/` 是唯一来源，禁止官方预编译包（拍板 D10）。
3. **服务端多实例**：接入层无状态，状态放 Postgres + Redis，随时可横向扩。
4. **客户端不可信**：所有安全判定在服务端，客户端只做表现层（ADR-0012）。
5. **一个客户端**：Flutter，一套代码出 Windows / macOS / Android。
6. **UI 与核心分离**：Dart 只画界面，协议、鉴权、解码、网络全在 Rust。

## 1. 服务端技术栈

| 层 | 选型 | 版本 | 现状 |
|---|---|---|---|
| 语言 | Rust | **1.95**（edition 2021；依赖 EasyTier 的 edition 2024 要求 ≥1.95） | 见 §4.1 |
| 异步运行时 | tokio | 1.54.1 | 已用 |
| Web 框架 | axum | 0.7.9 | 已用 |
| 中间件 | tower-http（trace / cors / fs / limit） | 0.5.2 | 已用 |
| WebSocket | axum `ws` + 自研 `Frame` 编解码 | 0.7.9 | 已用 |
| **数据库** | **PostgreSQL** | 15/16 | 已用（`Db` 就是 `PgPool`，迁移 0001–0011） |
| **数据访问** | **`sqlx`（编译期校验 + `sqlx-cli` 迁移）** | 0.8.x | 已用（`query_as::<_, Record>`，不引 ORM） |
| **缓存 / 短状态 / 扇出** | **Redis** | 7+ | 已用（presence/限流/验证码/锁/扇出） |
| 密码哈希 | argon2（Argon2id） | 0.5.3 | 已用 |
| 令牌 | HMAC-SHA256（hmac 0.12 + sha2 0.10） | 0.12 / 0.10 | 已用 |
| 序列化 | serde + serde_json | 1.0.229 / 1.0 | 已用 |
| HTTP 客户端 | reqwest（rustls，不引 OpenSSL） | 0.12.28 | 已用 |
| 日志 | tracing + tracing-subscriber（env-filter / json） | 0.1 / 0.3.23 | 已用 |
| 部署 | Docker + compose / K8s + systemd | — | 模板在，未生产验证 |
| 中继 | EasyTier relay / rendezvous 节点 | 源码 2.7.1 | **未部署**（G16） |
| 图形验证码 | Rust 侧自绘 PNG（不引第三方打码服务） | — | 未实现（G17） |

### 1.1 为什么是 Postgres 而不是 SQLite

| 维度 | SQLite（现状） | Postgres（目标） |
|---|---|---|
| 写入并发 | **单写者**，WAL 下仍只有一个写事务 | 多写者，MVCC |
| 多实例 | 跨机共享文件不可靠，等于不能扩 | 原生支持 |
| 备份 | 文件级快照，要停写 | PITR / 逻辑复制 |
| 半结构化字段 | 只有 TEXT 存 JSON | JSONB + GIN 索引 |
| 约束表达力 | 一般 | 部分索引、表达式唯一约束、CHECK |

原型用 SQLite 是因为"零依赖 + 单进程"，那是脚手架阶段的取舍，不是产品决策。

### 1.2 为什么是 `sqlx` 而不是 ORM

**ORM 确实能简化开发**，但简化的是"实体多、关系深"的场景。本项目的表只有 12 张左右、
关系浅（`user → device → session` 三层），查询以"筛选 + 分页 + 聚合"为主，ORM 帮不上忙的地方更多。

| 方案 | 好处 | 代价 |
|---|---|---|
| `sqlx` | SQL 写错在**编译期**报错；异步原生；迁移用 `sqlx-cli`；复杂查询不受限 | 要手写 SQL，`query_as!` 有样板 |
| `sea-orm` | CRUD 样板少，实体自动生成 | 生成代码难读；复杂查询仍要 raw；多一层学习成本 |
| `diesel` | 类型安全最强 | 同步，axum 里要 `spawn_blocking`；编译慢 |

**改用 sea-orm 的触发条件**：实体数 > 30、出现大量多表关联写入、或团队没人愿意写 SQL。

### 1.3 Redis 的用途（必须有）

presence、WS 信令跨实例扇出（pub/sub）、限流（登录/验证码/设备码）、图形验证码存储（TTL 120s）、
配对 PIN 中转（TTL 120s）、一次性票据、分布式锁（同设备单连接）、bootstrap 配置缓存。
详见 [ADR-0011](decisions/0011-data-layer-multi-instance.md) §3。

**不引入**：NATS / Kafka（规模不需要，多一套运维面）、ORM（见上）、Node/Python 运行时。

## 2. 客户端技术栈

### 2.1 目标形态

| 层 | 选型 | 版本 | 现状 |
|---|---|---|---|
| UI 框架 | **Flutter**（Dart） | 待定，锁 stable + `pubspec.lock` | **未建**（G22） |
| 业务核心 | Rust workspace（19 个 crate） | 1.95 | 已有 |
| Rust ↔ Dart | `flutter_rust_bridge` | 待定 | 未接 |
| 串流协议 | moonlight-common-c（C）经 `er-stream`（cc + bindgen） | 源码 `b618ef2` | 已编译，缺解码回调 |
| 视频渲染 | 三套原生纹理插件 | — | 未写 |
| ↳ Windows | C++ / D3D11 shared texture | — | 未写 |
| ↳ macOS | Objective-C++ / Metal + IOSurface | — | 未写 |
| ↳ Android | Kotlin/Java / SurfaceTexture | — | 未写 |
| 被控端引擎 | Sunshine（C++23，CMake ≥3.24） | 源码 `738edb6` | 托管外部二进制，**待改源码构建**（G13） |
| 组网 | EasyTier（Rust，edition 2024）经 `easytier-ffi` | 源码 2.7.1 | 已接入 `er-mesh` |
| 输入注入 | `er-input`（CGEventPost / SendInput） | — | macOS 真机验证 |
| 本地存储 | JSON 0600（身份、设备令牌、配对证书）；**只存短期凭据** | — | 已用 |
| 打包 | Windows MSIX/Inno + 签名、macOS .app/.dmg + 公证、Android AAB/APK + v2 签名 | — | 未做 |

### 2.2 加固与"逻辑上云"（ADR-0012）

客户端按**不可信**设计，规则全在服务端：

| 层 | 措施 |
|---|---|
| 架构 | 协议、鉴权、解密、判定全在 Rust；Dart 只做 UI |
| 构建 | release：`strip` + `lto="thin"` + `codegen-units=1`，无调试符号 |
| 传输 | TLS + 证书固定（pin 公钥） |
| 请求 | 每请求签名 `HMAC(device_secret, method+path+body_hash+ts+nonce)`，±60s，nonce 去重 |
| 凭据 | 设备令牌绑设备指纹；access 短 TTL；refresh 单次使用 |
| 完整性 | 安装包签名 + 启动校验 + 服务端拒绝低版本 |
| 运行时 | 检测调试器/注入 → 上报并降级，不直接崩溃 |
| 字符串 | 不硬编码服务端地址/密钥；敏感常量混淆 |
| 密钥 | EasyTier 网密钥短期、按设备、可撤销 |

**不做的**：自研加壳、把安全寄托在客户端、客户端本地存长期密钥。

### 2.3 现有旧壳（退役中，仅存档事实）

| 平台 | 现在的实现 | 语言/工具 |
|---|---|---|
| macOS | Cocoa + WKWebView 壳，`swiftc` 直编 | Swift 5 |
| Windows | `.cmd` 用 Edge `--app=` 打开网页 | Batch |
| Android | WebView 壳，`aapt2 → javac → d8 → zipalign → apksigner` | Java 17，Android SDK 35 |
| 界面 | React 18.3 + TypeScript 5.6 + Vite 5.4 + zustand 4.5 | `apps/web` |
| 测试 | vitest 2.1 + Playwright 1.65 | `apps/web` |

## 3. 版本与来源

| 组件 | 版本 / commit | 来源 |
|---|---|---|
| EasyTier | `602afeb` | `third_party/EasyTier`（源码构建） |
| Sunshine | 见 `third_party/Sunshine/VERSION` | `third_party/Sunshine`（源码构建，三条补丁见 `third_party/patches/README.md`） |
| moonlight-common-c | 见目录内 `VERSION` | `third_party/moonlight-common-c` |

> 二进制来源检查：`scripts/check_bundled_binaries.sh`（P6-T10）。

## 3. 上游版本表

| 上游 | 用途 | 固定 commit | 版本 | 构建方式 |
|---|---|---|---|---|
| EasyTier | 组网 / NAT 穿透 / 中继 | `6ddcb67` | 2.7.1 | `cargo`（path 依赖 `easytier-ffi`，进程内） |
| Sunshine | 采集 / 硬编 / GameStream 服务端 | `738edb6` | CMakeLists 写 0.0.0（走 git describe） | CMake ≥3.24 + C++23，需 boost / nlohmann-json / miniupnpc / pcre2 / opus / ffmpeg |
| moonlight-common-c | GameStream 客户端协议 | `b618ef2` | 无版本号 | `cc` 编译 + `bindgen` 生成绑定 |
| moonlight-qt | **只作参考**（渲染层照抄对象） | 未固定 | — | 不参与构建 |

> `third_party/` 被 `.gitignore` 排除，用 `scripts/vendor_upstreams.sh` 按上表 commit 复现。
> 上游二进制与相关脚本已于 2026-11-29 删除（`er-sidecar`、`fetch_easytier.sh`），只剩源码构建一条路。

## 4. 工具链与版本策略

### 4.1 Rust

| 项 | 值 | 位置 |
|---|---|---|
| CI 固定 | **1.95** | `.github/workflows/ci.yml` |
| `rust-toolchain.toml` | `stable`（**未固定**） | 仓库根 |
| workspace `rust-version` | `1.82`（**过期**） | `Cargo.toml` |

**口径冲突**：EasyTier 声明 `edition 2024` + `rust-version 1.95`，低于 1.95 无法构建 `er-mesh`。
**规范**：以 1.95 为准，代码阶段统一（G27）。

### 4.2 其它

| 工具 | 版本 | 用途 |
|---|---|---|
| PostgreSQL | 16+ | 主存储 |
| Redis | 7+ | 缓存 / 扇出 / 限流 |
| protoc | ≥ 3.20 | EasyTier 的 proto 编译（`easytier-proto` 的 build script 需要） |
| CMake | ≥ 3.24 | Sunshine |
| C++ | C++23 | Sunshine |
| Node | ≥ 20 | 管理台 |
| JDK | 17 | Android 构建 |
| Android SDK | 35 | Android 构建 |
| Flutter | stable（待定） | 客户端 |
| ffmpeg | 系统安装 | legacy 媒体管线 + Sunshine 依赖 |

## 5. 禁止清单

| 禁止 | 原因 |
|---|---|
| Tauri / Electron | 视频表面要叠原生窗口，Android 是 WebView 套壳（ADR-0010） |
| 上游官方预编译包 / 安装器 | 拍板 D10；CI 必须能查出产物里的上游二进制（G25） |
| 自研 P2P、自研编解码 | 与 D8 冲突；`er-net`/`er-media` 只保留不扩展 |
| 进程内保存会话状态 | 多实例下会丢；一律走 Redis（ADR-0011） |
| 客户端做安全判定 | 客户端不可信（ADR-0012） |
| 明文存密钥 / 令牌进日志 | security.md 第 10 节 |
| Web 端做远控画面 | GameStream 浏览器解不了（D9） |

## 6. 待定项

| 项 | 现状 | 谁定 |
|---|---|---|
| Flutter 与 Dart 具体版本 | 未定 | 建 `apps/client` 时锁 stable |
| `flutter_rust_bridge` 版本 | 未定 | 同上 |
| `sqlx` 迁移工具链（`sqlx-cli` vs 自写） | 未定 | 迁移 Postgres 时定 |
| 证书固定的 pin 方式（公钥 vs SPKI hash） | 未定 | 首次发版前定 |
| 客户端自动更新方案 | 未定 | 三平台各自实现，服务端下发清单 |

## 7. 与 CI 的关系

现在 CI 只跑 `cargo build/test`（三平台）+ Rust 1.95。技术栈扩展后要补：

| 新增检查 | 触发 |
|---|---|
| Sunshine 源码构建 | 改动 `third_party/Sunshine` 或 `er-sunshine` |
| Flutter analyze + build | 改动 `apps/client` |
| 产物不含上游二进制 | 每次打包 |
| `sqlx` 离线校验（`cargo sqlx prepare`） | 改动 SQL |
| `apps/web` 的 vitest + Playwright | 改动管理台 |
