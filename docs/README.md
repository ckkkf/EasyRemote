# 文档索引

> 整理于 2026-11-29。全仓 Markdown：`docs/` 39 份、根目录 2 份（`README.md`、`AGENTS.md`）、`deploy/` 1 份；`apps/` 下的 148 份是第三方依赖包自带的说明（Flutter/npm），不算我们的文档。没有历史堆积。
> 改文档前先看第 3 节的规则。

## 1. 冲突时听谁的

1. **[product/requirements.md](product/requirements.md)** —— 需求基线 V2.0，唯一权威
2. **[architecture/overview.md](architecture/overview.md)** + **[tech-stack.md](architecture/tech-stack.md)** + **[decisions/0008–0010](architecture/decisions/)**
3. architecture 下的 client / server / security / known-gaps
4. [plan/development-master-plan.md](plan/development-master-plan.md) —— 执行层：阶段划分与验收，与上文冲突时以上文为准
5. research/* —— 上游源码与竞品调研，**工程参考，不是需求**
6. operations/* —— 官方云运维手册

## 2. 文件清单

### 产品（2）

| 文件 | 说明 |
|---|---|
| [product/requirements.md](product/requirements.md) | 需求基线 V2.0：定位、平台、账号、设备、三种连接、网络、串流、F1–F15、验收 |
| [product/saas-baseline.md](product/saas-baseline.md) | 拍板台账 D1–D14 + 被否决方案 |

### 计划（1）

| 文件 | 说明 |
|---|---|
| [plan/development-master-plan.md](plan/development-master-plan.md) | **开发主线总领计划**：阶段 P0–P12、进度跟踪表、缺口归属、验收矩阵；执行层文档，不改需求 |

### 架构（6）

| 文件 | 说明 |
|---|---|
| [architecture/overview.md](architecture/overview.md) | 系统组成、控制面/数据面边界、九步连接时序、仓库结构、状态表 |
| [architecture/tech-stack.md](architecture/tech-stack.md) | **技术栈规范**：服务端（Postgres/sqlx/Redis）、客户端（Flutter + 加固）、上游版本、禁止清单 |
| [architecture/client-architecture.md](architecture/client-architecture.md) | Flutter + Rust 分工、crate 依赖、连接流程、打包；legacy 会话收进附录 |
| [architecture/server-architecture.md](architecture/server-architecture.md) | 路由、WS 信令、表结构、状态机；第 12 节是拍板后的目标态 |
| [architecture/security.md](architecture/security.md) | 信任边界、账号/设备/连接授权、EasyTier 与 GameStream 的安全事实、验收清单 |
| [architecture/known-gaps.md](architecture/known-gaps.md) | 42 条缺口（G 20 + N 22）逐条标状态：24 ✅ / 12 🟡 / 6 ⛔，每条关闭项附测试或文件证据；汇总与卡点归类见 §9 |

### 决策记录（15）

| 编号 | 状态 |
|---|---|
| [0001 核心栈](architecture/decisions/0001-core-stack.md) | 部分被 0010 取代 |
| [0002 自建数据面](architecture/decisions/0002-data-plane.md) | 已作废（0009） |
| [0003 控制面单体](architecture/decisions/0003-control-plane.md) | 有效，补充为单云（0008） |
| [0004 加密与会话密钥](architecture/decisions/0004-crypto.md) | 部分作废（Noise 不再保护主路径） |
| [0005 ffmpeg 媒体管线](architecture/decisions/0005-media-pipeline.md) | 已作废（0009） |
| [0006 本地密钥存储](architecture/decisions/0006-secret-storage.md) | 有效 |
| [0007 上游集成](architecture/decisions/0007-upstream-boundary.md) | 有效，由 0009 收紧 |
| [0008 单一官方云](architecture/decisions/0008-single-cloud-saas.md) | **现行** |
| [0009 上游二开边界](architecture/decisions/0009-fork-upstream-stack.md) | **现行** |
| [0010 Flutter 客户端](architecture/decisions/0010-client-stack-flutter.md) | **现行** |
| [0011 数据层与多实例](architecture/decisions/0011-data-layer-multi-instance.md) | **现行**（Postgres + sqlx + Redis） |
| [0012 客户端信任模型](architecture/decisions/0012-client-hardening.md) | **现行**（服务端权威 + 反逆向） |
| [0013 媒体桥粘性](architecture/decisions/0013-media-bridge-affinity.md) | **现行**（房间留进程内 + LB 按 session 粘性） |
| [0014 降档=重连](architecture/decisions/0014-quality-downgrade-reconnect.md) | **现行**（运行中降档用新档位重连） |
| [0015 legacy 退役](architecture/decisions/0015-legacy-retirement.md) | **现行**（不删 legacy、边界由脚本强制） |

> ADR 只增不改：作废的也不删，因为"为什么否决"本身是决策依据。

### 调研（4）

| 文件 | 说明 |
|---|---|
| [research/competitor-analysis.md](research/competitor-analysis.md) | UU 远程功能、收费、信任模型调研（功能矩阵里"EasyRemote"一列是旧口径，已标作废） |
| [research/easytier-analysis.md](research/easytier-analysis.md) | EasyTier 源码分析：虚拟 IP、路由、打洞、中继、C ABI |
| [research/sunshine-analysis.md](research/sunshine-analysis.md) | Sunshine 源码分析：采集、编码器、GameStream 服务端 |
| [research/moonlight-analysis.md](research/moonlight-analysis.md) | Moonlight 源码分析：回调契约、RTSP 握手、解码、输入 |

### 运维（3）

| 文件 | 说明 |
|---|---|
| [operations/deployment.md](operations/deployment.md) | 官方云部署：拓扑、relay、备份与恢复演练、灰度发布顺序、强制升级、排查表 |
| [operations/e2e-two-hosts.md](operations/e2e-two-hosts.md) | 两机跨网联调手册：准备清单、脚本用法、人工判定表、失败排查顺序 |
| [operations/perf-budget.md](operations/perf-budget.md) | 性能预算与测量方法：三个指标各平台怎么采、为什么不用 `time`、现状为何没有数字 |

### 合规（1）

| 文件 | 说明 |
|---|---|
| [legal/distribution.md](legal/distribution.md) | 分发与许可证义务：组件许可证表、哪些补丁必须开源、分发四项义务、客户端 GPLv3 结论 |

### 实测报告（4）

| 文件 | 说明 |
|---|---|
| [reports/p2-security.md](reports/p2-security.md) | P2 安全基线验收（限流/签名/验证码/指纹） |
| [reports/security-acceptance.md](reports/security-acceptance.md) | 安全清单 §14 十条逐条结果与证据 |
| [reports/failure-drill.md](reports/failure-drill.md) | 故障演练：PG/Redis 不可用时的表现与修掉的问题 |
| [reports/loadtest.md](reports/loadtest.md) | 压测：200 连接实测数字，并写明「不能代表 1 万」 |

## 3. 维护规则

1. **改需求** → 只改 requirements.md，并新增 ADR；不要去改调研文档。
2. **写"计划中"的能力** → 必须同时在 known-gaps 里有一条，否则算吹牛。
3. **引用上游行为** → 必须给版本（`third_party/VERSIONS.md`）。
4. **作废内容** → 直接删，不留在仓库里堆积；需要追溯就看 git 历史。
5. **出现"用户自建服务端 / 手机号登录 / Web 远控 / 六平台承诺"** → 旧口径，视为文档缺陷。

## 4. 本次清理删掉了什么

| 已删除 | 原因 |
|---|---|
| `docs/提示词.md` | 最初的任务书，已被 requirements V2.0 完全取代 |
| `RALPH.md` | 已完成的历史任务书（命令行双端闭环） |
| `architecture/network-architecture.md` | 自研 STUN/打洞/可靠流，已由 EasyTier 取代 |
| `architecture/streaming-architecture.md` | ffmpeg 管线，已由 Sunshine 取代 |
| `research/platform-capability.md` | 六平台能力评估，平台范围已收窄；关键权限约束已并入 requirements 第 2 节 |
| `operations/acceptance-report.md` | 旧形态的验收快照（生成物） |
| `operations/cross-network-acceptance.md` | 旧形态的两机验收手册 |
| `operations/windows-controls-mac.md` | 旧形态的跨机操作记录 |
| `apps/desktop`、`apps/desktop-windows`、`apps/android` | 三个旧壳已退役（ADR-0010），**目录与代码一并删除** |

需要追溯时用 `git log --diff-filter=D -- docs/` 找回来。

### 2026-11-29 代码清理

| 已删除 | 原因 |
|---|---|
| `apps/desktop`、`apps/desktop-windows`、`apps/android` | 三个旧壳被 Flutter 客户端取代（ADR-0010） |
| `crates/er-sidecar` | 与 `er-mesh` 重复，且拉外部二进制违反 D10；`er-daemon` 已改接 `er-mesh` |
| `crates/er-cli/src/acceptance.rs` + `acceptance-report` 子命令 | 生成的报告指向已删除的旧文档（G26） |
| `scripts/{fetch_easytier,acceptance,drill_two_hosts,verify_real_capture,make_dmg,make_windows_installer}` | 对应能力已删除或已被新路径取代 |
| `deploy/install.sh`、`deploy/windows/` | 面向"用户自建"，与单云形态不符 |
| `build/`、`dist/`、`bundle/`、`apps/web/dist`、`data/*.db` | 构建产物与运行时数据，可重新生成 |

清理后 `cargo check --workspace` 与 `cargo test -p er-daemon -p er-mesh` 通过。
