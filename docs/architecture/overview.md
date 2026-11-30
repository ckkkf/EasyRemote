# 总体架构（2026-11-29 重写）

> **本文是架构入口，与 [需求基线 V2.0](../product/requirements.md) 对齐。**
> 决策：[ADR-0008](decisions/0008-single-cloud-saas.md) 单云、[ADR-0009](decisions/0009-fork-upstream-stack.md) 上游二开、
> [ADR-0010](decisions/0010-client-stack-flutter.md) Flutter 客户端。
> 拍板台账：[saas-baseline.md](../product/saas-baseline.md)。
>
> **核实基准**：2026-11-29 工作树 `d3ab149`。所有"已实现/未实现"的判断来自读代码，不来自旧文档。

## 0. 文档地图与权威顺序

冲突时的优先级（从高到低）：

1. [requirements.md](../product/requirements.md) —— 需求基线 V2.0
2. 本文件 + [tech-stack.md](tech-stack.md) + 三份 ADR（0008/0009/0010）
3. [client-architecture.md](client-architecture.md)、[server-architecture.md](server-architecture.md)、[security.md](security.md)
4. `docs/research/*` —— 上游源码与竞品调研，工程参考，不是需求
5. `docs/operations/*` —— 运维手册（只覆盖官方云）

## 1. 系统组成

```
                     ┌──────────────────── 我方服务器（唯一官方云）────────────────────┐
                     │  er-server（axum + Postgres + Redis）                           │
  客户端 ──HTTPS/WSS─►│   auth · captcha · devices · sessions · bootstrap · admin       │
  (Flutter)          │  EasyTier relay / rendezvous 节点（转发加密隧道）                │
                     └───────────────┬──────────────────────────────┬─────────────────┘
                                     │ 下发：网名/密钥/peers/虚拟IP   │ 会话裁决 + PIN 中介
                     ┌───────────────▼──────────────┐   ┌───────────▼──────────────┐
                     │ 被控端（Sunshine 源码构建）    │   │ 主控端（moonlight-common-c）│
                     │  采集 → 硬编 → GameStream     │◄──┤  解码 → 纹理渲染 → 输入     │
                     └───────────────┬──────────────┘   └───────────┬──────────────┘
                                     └──── EasyTier 虚拟网（P2P，失败走 relay）────┘
```

三个上游的角色：

| 上游 | 承担 | 我们的适配层 | 现状 |
|---|---|---|---|
| EasyTier | 虚拟组网、NAT 穿透、中继 | `er-mesh`（`easytier-ffi`，进程内） | 已接入 |
| Sunshine | 采集、硬编、GameStream 服务端 | `er-sunshine`（托管子进程 + 配置注入） | **不合格**：现在拉外部二进制 |
| moonlight-common-c | GameStream 客户端协议 | `er-stream`（`cc` 编译 + bindgen） | 已接入；缺解码/渲染回调 |

## 2. 仓库结构

| 路径 | 内容 | 状态 |
|---|---|---|
| `crates/er-core` | 标识、错误码、配置、日志 | 主干 |
| `crates/er-proto` | REST/WS/对等/媒体/文件/输入/剪贴板线格式 | 主干（对等/媒体部分 legacy） |
| `crates/er-crypto` | 设备身份、Noise、AEAD、票据、密钥存储 | 部分 legacy（Noise 会话不再用于主路径） |
| `crates/er-server` | 控制面 + 运营接口 + UDP 中继（legacy） | 主干，待加 captcha/设备码/策略/bootstrap/admin |
| `crates/er-mesh` | EasyTier 进程内组网 | **主路径** |
| `crates/er-stream` | moonlight-common-c 源码编译 + FFI | **主路径** |
| `crates/er-pairing` | GameStream 配对协议（按 Sunshine nvhttp.cpp 实现） | **主路径** |
| `crates/er-sunshine` | Sunshine 进程托管 + 配置 | 主路径，**待改成源码构建** |
| `crates/er-net` | STUN/候选/打洞/可靠流/媒体分片 | legacy |
| `crates/er-agent` | 会话编排（Noise + 可靠流）、WS 媒体桥 | legacy |
| `crates/er-media` | ffmpeg 采集/编解码 | legacy（Sunshine 接管采集编码） |
| `crates/er-input` | HID 映射 + 平台注入 | 可用（GameStream 路径待接） |
| `crates/er-files`、`er-clipboard` | 文件传输、剪贴板同步 | 可用（GameStream 会话内待接） |
| `crates/er-hostd`、`er-control` | 命令行主机/控制端 | **保留工具**：无 GUI 环境（服务器/CI/排障）只能用它 |
| `crates/er-data` | 虚拟网内数据通道（文件/剪贴板） | 可用（P9） |
| `crates/er-control-client` | 控制面 HTTP/WS 客户端 | 可用（P12 从 legacy 抽出） |
| `crates/er-cli` | 诊断工具 `doctor` / `selftest` | 保留 |
| `apps/client` | Flutter 客户端 | **已建**：7 个页面 + 连接状态机 + 权限引导；纹理插件待 Xcode |
| `apps/web` | 服务端自带管理台 + 运营后台 | 保留，不做远控画面（残留已清） |
| `third_party/` | EasyTier、Sunshine、moonlight-common-c 源码 + 补丁 | 构建来源 |

## 3. 控制面与数据面边界

| 通道 | 传输 | 承载 | 谁能读 |
|---|---|---|---|
| 控制面 | HTTPS/WSS | 账号、设备、设备码、策略、会话裁决、bootstrap 下发、配对 PIN 中介、审计 | 服务端（不含画面/文件内容） |
| 数据面 | EasyTier 虚拟网（UDP） | GameStream 视频/音频/输入；文件与剪贴板 | 只有两端；relay 节点只见加密隧道流量 |

**不变量**：

1. 服务端**不转发画面/音频明文**，不做转码。NAT 打不通时由 EasyTier relay 转发加密隧道。
2. **不存在绕过服务端的连接入口**：没有会话就没有建连参数。
3. 上游代码只能来自 `third_party/` 源码，产物中不得出现上游官方二进制。
4. 账号即网络边界：设备撤销 → 立即失去入网资格。

## 4. 一次连接的完整时序

```
① 登录        客户端 → /auth/login（用户名/邮箱 + 密码 + 图形验证码）→ access/refresh
② 启动        /client/bootstrap → 接入点、EasyTier 网名/密钥/peers、本机虚拟 IP、串流参数
③ 入网        er-mesh 起 EasyTier 实例（进程内），同账号设备互相可达
④ 发起        主控端 → POST /sessions {设备码 或 device_id}
⑤ 放行        服务端按被控端策略：免密直接 approved / 验证码 verify / 弹窗等被控端 approve
⑥ 建连参数    approved 后下发：对端虚拟 IP、GameStream 端口、一次性配对 PIN
⑦ 配对        er-pairing 用 PIN 完成 GameStream 配对（首次），之后凭证书直连
⑧ 串流        moonlight-common-c 拉流 → 解码 → Flutter 纹理上屏；输入回传
⑨ 结束        任一端 end / 超时 / 断线 → 服务端落审计
```

## 5. 客户端形态

- **一套 Flutter 应用**覆盖 Windows / macOS / Android；Rust 核心经 `flutter_rust_bridge` 接入。
- 视频：Flutter 原生 GPU surface 纹理（Windows D3D11、macOS IOSurface、Android SurfaceTexture）。
- 被控端常驻托盘、开机自启、连接申请弹窗、一键暂停被控。
- 桌面端同时具备主控与被控；Android 只做主控。

## 6. 服务端形态

**多实例是默认形态**（[ADR-0011](decisions/0011-data-layer-multi-instance.md)）：

- 接入层无状态，可任意扩缩；
- **Postgres** 存持久化数据（账号、设备、会话、审计）；
- **Redis** 存短状态并做跨实例扇出（presence、WS 信令 pub/sub、限流、验证码、配对 PIN、分布式锁）；
- 中继是独立集群（EasyTier relay），按地域就近下发。

详见 [server-architecture.md](server-architecture.md) 第 10、12 节。

## 7. 平台矩阵

| 平台 | 主控 | 被控 | 采集 | 注入 | 备注 |
|---|---|---|---|---|---|
| Windows | 是 | 是 | Sunshine（DXGI） | Sunshine | 必交付 |
| macOS | 是 | 是 | Sunshine（SCK/AVFoundation） | Sunshine | 需屏幕录制 + 辅助功能权限 |
| Android | 是 | 否 | — | — | 必交付主控端 |
| iOS | 是 | 否 | — | — | 后置 |
| Linux | 否 | 否 | — | — | 不做 |
| Web | 否 | 否 | — | — | 只做管理台 |

## 8. 现状状态表（以代码为准）

| 能力 | 状态 | 证据 |
|---|---|---|
| 控制面（账号/设备/会话/WS/审计） | 已实现 | `crates/er-server`，68 项测试 |
| 图形验证码 / 用户名 / 设备码 / 策略 / bootstrap / admin | **未实现** | 需求 F1/F2/F3/F15 |
| EasyTier 进程内组网 | 已实现 | `crates/er-mesh` |
| moonlight-common-c 源码编译 + 配对 | 已实现 | `crates/er-stream`、`er-pairing` |
| Sunshine 源码构建 | **未实现**（现拉外部二进制） | `er-sunshine::locate_binary` |
| 解码 + 渲染 | **未实现** | 只有裸流 dump 与调试用 MJPEG |
| Flutter 客户端 | **未建** | `apps/client` 不存在 |
| 托盘 / 自启 / 连接弹窗 | **未实现** | `er-hostd` 是命令行 |
| 文件 / 剪贴板（自研路径） | 已实现 | `er-files`、`er-clipboard` |
| 自研 P2P / WS 媒体桥 / ffmpeg 管线 | 已实现但 **legacy** | `er-net`、`er-agent`、`er-media` |

## 9. 已知缺口

见 [known-gaps.md](known-gaps.md)。G13–G25 是本次拍板带来的新缺口，逐条写了关闭条件。

## 10. 维护约定

- 本文与需求基线冲突时改本文；与 ADR 冲突时改本文或新增 ADR。
- 任何"计划中"的能力必须同时出现在 known-gaps 里，否则视为吹牛。
- 引用上游行为必须给出版本（`third_party/VERSIONS.md`）。
