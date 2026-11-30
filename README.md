# EasyRemote

**跨平台远程控制与游戏串流产品**，对标网易 UU 远程：装完登录，同账号设备自动组网，
设备列表点一下就连上。用户感知不到网络、端口、配对码这些东西。

> **状态：重构中。** 2026-11-29 拍板把产品形态定为"单一官方云 + 上游二开 + Flutter 客户端"，
> 旧的自研 P2P / 网页壳 / 外部二进制方案已降级为 legacy。
> 需求：[docs/product/requirements.md](docs/product/requirements.md)（V2.0 基线）；
> 架构：[docs/architecture/overview.md](docs/architecture/overview.md)；
> 决策：[ADR-0008](docs/architecture/decisions/0008-single-cloud-saas.md)、
> [ADR-0009](docs/architecture/decisions/0009-fork-upstream-stack.md)、
> [ADR-0010](docs/architecture/decisions/0010-client-stack-flutter.md)。

## 产品形态

| 项 | 结论 |
|---|---|
| 服务端 | **只有一个官方云**，我方运营；客户端不暴露服务器地址 |
| 账号 | 用户名/邮箱 + 密码 + 图形验证码；必须先登录 |
| 网络 | EasyTier 组网，同账号自动入网，配置由服务端下发 |
| 串流 | Sunshine 被控 + moonlight-common-c 主控，GameStream 协议 |
| 客户端 | Flutter 一套代码：Windows / macOS（主控+被控）、Android（仅主控） |
| 连接方式 | 设备码+连接验证码 / 免密 / 设备码+弹窗申请 |
| 不做 | 企业自建、临时协助、手机号、计费、Linux 客户端、移动端被控、Web 远控画面 |

## 架构一览

```
                     ┌──────────── 我方服务器（唯一官方云）────────────┐
  客户端 ──HTTPS/WSS─►│ er-server：auth · captcha · devices · sessions  │
  (Flutter)          │            bootstrap · admin · 审计             │
                     │ EasyTier relay / rendezvous（转发加密隧道）      │
                     └───────┬──────────────────────────────┬──────────┘
                             │ 下发网名/密钥/peers/虚拟 IP     │ 会话裁决 + PIN 中介
               ┌─────────────▼─────────────┐   ┌────────────▼─────────────┐
               │ 被控端：Sunshine（源码构建）│◄──┤ 主控端：moonlight-common-c │
               │ 采集 → 硬编 → GameStream   │   │ 解码 → 纹理 → 输入         │
               └─────────────┬─────────────┘   └────────────┬─────────────┘
                             └──── EasyTier 虚拟网（P2P，失败走 relay）────┘
```

## 仓库结构

```
crates/
  er-core        id / 错误码 / 配置 / 日志
  er-proto       线格式（REST / WS / 对等 / 媒体 / 文件 / 输入 / 剪贴板）
  er-crypto      设备身份、Noise、AEAD、票据、密钥存储
  er-server      控制面（axum + Postgres + Redis）+ 运营接口
  er-mesh        EasyTier 进程内组网                       ← 主路径
  er-stream      moonlight-common-c 源码编译 + FFI          ← 主路径
  er-pairing     GameStream 配对协议                        ← 主路径
  er-sunshine    Sunshine 进程托管 + 配置注入               ← 主路径（待改源码构建）
  er-input       HID 映射 + 平台注入
  er-files       文件传输（断点续传、SHA-256 校验、路径沙箱）
  er-clipboard   剪贴板同步
  er-cli         诊断工具（doctor / selftest）
  er-net         自研 STUN/打洞/可靠流/媒体分片             ← legacy
  er-agent       自研会话编排 + WS 媒体桥                    ← legacy
  er-media       ffmpeg 采集与编解码                        ← legacy
  er-hostd       被控端命令行守护                  ← 保留：无 GUI 的服务器/CI 环境只能用它
  er-control     主控端命令行                      ← 保留：同上，也是排障工具
  er-client-api  Flutter 的 Rust 门面（登录/设备/权限快照）
apps/
  client         Flutter 主控端（P8，页面与状态机已建；纹理插件待做）
  web            服务端自带管理台（只做管理，不做远控画面）
third_party/     EasyTier、Sunshine、moonlight-common-c 源码 + 补丁
docs/            需求 / 架构 / 决策 / 调研 / 运维
```

## 定位：哪些是主路径、哪些是保留工具

| 分类 | 内容 | 说明 |
|---|---|---|
| **主路径** | `er-mesh`（组网）、`er-stream`（串流）、`er-pairing`（配对）、`er-sunshine`（被控宿主）、Flutter 客户端 | 产品形态就是这条链路 |
| **服务端** | `er-server`（控制面）、`er-data`（虚拟网内数据通道） | 唯一官方云 |
| **保留工具** | `er-hostd`、`er-control`、`er-cli` | 没有图形界面的环境（服务器、CI、排障）只能靠它们；**不删** |
| **legacy** | `er-net`、`er-agent`、`er-media` | 自研会话路径，已被 EasyTier + Sunshine 取代；保留为对照与迁移参考，不再扩展（见 ADR-0011） |

判断标准：**用户能看到的链路是主路径；只为开发/运维存在的命令是工具；被取代但还有参考价值的是 legacy。**

## 现在能跑什么

| 能力 | 状态 |
|---|---|
| 控制面：账号、设备、会话、WS 信令、审计 | 能跑（`cargo run -p er-server -- --config <path>`） |
| 图形验证码 / 用户名 / 设备码 / 连接策略 / bootstrap / 运营后台 | **未实现** |
| EasyTier 进程内组网 | 能跑（`er-mesh`） |
| GameStream 客户端协议 + 配对 | 能跑，可拿裸流（`er-control stream`） |
| Sunshine 源码构建 | **未实现**（现在找一个已安装的 sunshine 二进制） |
| 解码渲染 / Flutter 客户端 / 托盘 | **未实现** |
| 文件传输 / 剪贴板（自研路径） | 能跑 |
| 自研 P2P、WS 媒体桥、ffmpeg 管线 | 能跑但是 legacy |

## 开发

前置：Rust 1.95、**protoc**（EasyTier 的 proto 编译）、CMake（Sunshine）、Node 20+（管理台）、Flutter SDK（客户端，待建）。

```bash
cargo test --workspace                      # 全仓测试
cargo run -p er-cli -- doctor --json        # 本机自检（权限/编码器/STUN/控制面）
cargo run -p er-server -- --config deploy/server.example.json
cd apps/web && npm ci && npm run dev        # 管理台
```

上游源码不在仓库里时需要先拉：

```bash
./scripts/verify-all.sh      # 全仓自检：Rust + Web + Flutter + 边界 + 进度表
./scripts/check-test-deps.sh # 跑测试前先探 Postgres/Redis，不通就说是环境问题
./scripts/check-doc-structure.sh # 文档结构：列表不断号、表格不超列、链接不 404
./scripts/check-audit-actions.sh # 审计动作表：代码常量与文档 §4.2 逐条对齐
./scripts/check-redis-keys.sh   # R9：Redis 键前缀只能写在 redis_keys.rs
./scripts/check-doctor-checks.sh # er-cli doctor 的检查项与文档表格对齐
./scripts/smoke-server.sh    # 真二进制冒烟：用配置文件起进程，探 8 个端点 + 看响应形状
./scripts/clean-test-schemas.sh  # 手工清理集成测试留下的 t_<随机> schema
./scripts/soak.sh            # 压测与长跑（带 RSS 采样）
./scripts/soak-summary.py     # 把长跑数据整理成报告片段（§11 用）
./scripts/find-unwired.sh    # 找「写了但没人用」的四类：Rust 公开函数 / Web 组件 / Flutter 页面与 API / 服务端端点（只报告，不判失败）
./scripts/vendor_upstreams.sh
./scripts/build_sunshine.sh
```

**其余 `check-*.sh` 与 `guard-test-schemas.sh` 由 `verify-all.sh` 逐个调用**（错误码三方一致、路由表、鉴权矩阵、
i18n、验收报告、TODO 编号、legacy 边界、产物二进制、发版清单……），不需要单独跑。
真机联调相关的 `e2e-two-hosts.sh` / `net-probe.sh` / `drill.sh` 需要两台机器或真实网络，
用法写在各自文件头。

**硬规则**：禁止依赖上游官方预编译包。EasyTier / Sunshine / Moonlight 只能从 `third_party/` 源码构建；
安装包、构建产物、CI 缓存里都不得出现上游官方二进制。

## 文档

| 文档 | 作用 |
|---|---|
| [docs/product/requirements.md](docs/product/requirements.md) | **需求基线 V2.0**（唯一权威） |
| [docs/product/saas-baseline.md](docs/product/saas-baseline.md) | 拍板台账（D1–D14 与理由） |
| [docs/architecture/overview.md](docs/architecture/overview.md) | 架构入口 |
| [docs/architecture/tech-stack.md](docs/architecture/tech-stack.md) | 技术栈规范（客户端/服务端/上游版本） |
| [docs/architecture/known-gaps.md](docs/architecture/known-gaps.md) | 已知缺口与关闭条件 |
| [docs/architecture/main-chain.md](docs/architecture/main-chain.md) | **连接主链现状**：10 步逐条标通/不通 |
| [docs/reports/handover.md](docs/reports/handover.md) | **交接：当前状态、剩余任务需要什么、别踩的坑** |
| [docs/reports/audits.md](docs/reports/audits.md) | **审计记录**：查过哪些面、结论是什么（含「查过没问题」） |
| [docs/architecture/decisions/](docs/architecture/decisions/) | ADR 0001–0010 |
| [docs/research/](docs/research/) | 上游源码与竞品调研（工程参考） |
| [docs/operations/deployment.md](docs/operations/deployment.md) | 官方云部署与运维 |
| [docs/operations/doctor.md](docs/operations/doctor.md) | 自检工具 `er-cli doctor`：8 个检查项与判读 |
| [docs/operations/revoke-device.md](docs/operations/revoke-device.md) | 撤销一台设备：做了什么、**没做什么**、四步处置清单 |
| [docs/README.md](docs/README.md) | 文档索引与权威顺序 |
| [docs/plan/development-master-plan.md](docs/plan/development-master-plan.md) | **开发主线总领计划**（P0–P12、进度跟踪、验收矩阵） |

## 许可

未定。上游为 GPLv3（Sunshine、moonlight-common-c）与 Apache-2.0（EasyTier），
分发义务见 `docs/architecture/known-gaps.md` G21（拍板：暂缓处理）。
