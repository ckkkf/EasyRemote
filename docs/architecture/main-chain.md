# 连接主链：现在到哪一步了

> 核实基准：2026-11-30 工作树。
> 这份文件只回答一个问题：**从「打开客户端」到「看到对方屏幕、键鼠可用」，每一步现在真的通吗？**
> 每条结论都标了证据（代码位置或测试名）或缺口编号；没有证据的地方写「未验证」。

## 0. 一页结论

| # | 步骤 | 服务端 | Rust 客户端 | Flutter 客户端 | 缺口 |
|---|---|---|---|---|---|
| 1 | 注册（图形验证码） | ✅ | — | ✅ | — |
| 2 | 登录 + **令牌自动刷新** | ✅ | ✅ | ✅ | — |
| 3 | 设备列表（**15 秒自动刷新 + 下拉**） | ✅ | ✅ | ✅ | — |
| 4 | 建会话（三种策略） | ✅ | ✅ | ✅ | — |
| 5 | **被控端审批** | ✅ | ✅（自动） | — | **G38**：桌面被控端不会问人 |
| 6 | 会话状态推进到 active | ✅ | ✅ | ✅（2 秒轮询） | — |
| 7 | **取建连参数 / 数据通道令牌** | ✅ | ✅ | ⛔ | **G35**：Dart 侧没有数据通道 |
| 8 | **画面（视频解码 + 纹理上屏）** | ✅ | ✅ | ⛔ | **G22**：没有 SurfaceTexture 插件 |
| 9 | **键鼠输入** | ✅ | ✅ | ⛔ | **G35**：`onInput` 没有接收方 |
| 10 | 剪贴板 / 文件传输 | ✅ | ✅ | ⛔ | G32 数据面已上线，客户端未接 |

**一句话**：服务端与 Rust 客户端这条链是通的（Rust 侧走的是 legacy 承载，随 P12 退役）；
**Flutter 客户端走到第 6 步就断了**——能注册登录、能看设备与在线状态、能建会话并看到「已连接」，
**但看不到画面、也发不了输入**。

账号域（主链之外，但用户第一步就会用到）Flutter 侧是完整的：
注册/登录/令牌自动刷新、设备列表自动刷新、会话历史（从服务端拉）、退出登录清空本地数据。

## 1. 怎么读「Rust 客户端」这一列

`er-hostd`（被控）与 `er-control`（主控）是**过渡形态**（见 G1），它们经 `er-daemon`/`er-media`
把 moonlight-common-c 接起来，所以媒体与输入是通的。但这条路径属于 P12 要退役的 legacy，
**不代表产品形态已经跑通**。产品形态是 Flutter 客户端（G22）。

## 2. 逐步证据

### 第 1–3 步：账号与设备

- 服务端：`auth::register` / `auth::login` / `auth::refresh` 与设备 CRUD；
  鉴权矩阵用例 `every_protected_route_rejects_unauthenticated_requests` 覆盖全部 54 个端点。
- Flutter：`apps/client/lib/pages/login_page.dart`（含注册模式与验证码重取）、
  `devices_page.dart`；用例 `register_test.dart`（2 条）、`devices_navigation_test.dart`（2 条）。

### 第 2–3 步的补充：令牌与在线状态

- **令牌自动刷新**：access token 只有 15 分钟。`ErApi._send` 收到 ER-1002/1003 时
  用 refresh token 换新令牌并**重放这次请求**（只重放一次）；并发请求由 `_refreshing` 去重。
  没有这一层的话，用满 15 分钟客户端就废了。
- **在线状态会自己更新**：设备页 15 秒定时刷新 + 下拉刷新（与 Web 控制台同一节奏）。

### 第 4 步：建会话

- 服务端：`POST /api/v1/sessions`，`decide_auto_approve` 按策略与无人值守开关裁决。
- Flutter：`SessionDriver.connect`；用例 `session_driver_test.dart`。

### 第 5 步：审批 —— **这里是最大的断点**

- Web 控制台：`HostApprovalModal` 有完整的同意/拒绝/PIN/过期。
- 桌面被控端 `er-hostd`：只有布尔 `auto_approve`，**没有「问用户」这条路**（G38）。
  拒绝理由已改成实话：「本机还没有审批界面，请改用无人值守或从控制台批准」。

### 第 6 步：状态推进

- Flutter 没有信令通道，靠 `ConnectFlow` 的 2 秒轮询（用例：`等批准期间会轮询` / `终态之后不再轮询`）。
- 轮询在 `creating` / `waitingApproval` / `approved` 三个阶段打接口，其余阶段不打。
- 失败后**能重试**（`SessionDriver.connect` 允许从 `idle` 或可重试的 `failed` 发起）；
  可重试的判定按「瞬时性」而不是「严重性」——网络/离线/编解码/服务端临时故障可重试，
  权限与状态冲突不可重试（用例钉住两个方向）。

### 第 7–9 步：为什么 Flutter 到这里就断了

`apps/client/lib/api/er_api.dart` 调用的端点只有这些：

```
/api/v1/auth/captcha   /api/v1/auth/login   /api/v1/auth/register
/api/v1/client/bootstrap   /api/v1/sessions（建/查/验码/结束）   /api/v1/devices（列/PIN）
```

**没有** `/sessions/:id/connect`、**没有** `/data-token`、**没有**媒体 WebSocket——
全仓 `apps/client/lib` 里 `WebSocket` 出现 0 次。

所以「已连接」之后没有任何东西可做：取不到建连参数、开不了数据通道、拿不到视频帧、
也没有接收输入事件的传输层（`RemotePage` 的 `onInput` 是 null，界面上有橙色提示，见 G35）。

## 3. 这条链上修掉过的断点（2026-11-30）

前 1–6 步现在能走通，不是一开始就能。这些是真正修过的断点，每条都有用例钉住：

| 断点 | 症状 | 修法 |
|---|---|---|
| 连接按钮不发请求 | 点了没反应 | `SessionDriver` 接上 `ErApi` |
| 设备点了没反应 | 列表不可点 | `ListTile.onTap` + 回调 |
| 连上不跳转 | 停在连接页 | `ConnectFlow` 在 `active` 时 `pushReplacement` |
| 诊断/历史/设置没入口 | 用户进不去 | 设备页右上角菜单 |
| 没有注册入口 | 第一步就走不动 | 登录页模式切换 |
| 审批永远等不到 | 被控端同意了主控端不知道 | 2 秒轮询 |
| 重试按钮是死的 | 失败后再点没请求 | 允许从可重试的 `failed` 发起 |
| 可重试判定反了 | 权限错误给重试、网络错误不给 | 按「瞬时性」重排 |
| 用满 15 分钟就废 | 令牌过期没人刷新 | 401 → 刷新 → 重放 |
| 退出没清历史 | 换个人看到上一个人的记录 | `signOut` 清全部 |
| 在线状态是死的 | 一直显示打开页面那一刻 | 15 秒定时 + 下拉刷新 |

**共同点**：每一条都是「代码看起来对、用户用不了」。单测抓不到，只有把路径走一遍才露。

## 3.5 子系统成熟度：模块 / 服务 / 可用

这个仓库里「已上线」经常被用在三种完全不同的状态上，读的人会误解。所以分开列：

| 状态 | 意思 |
|---|---|
| **① 模块实现** | 有代码、有用例、`cargo test` 绿 |
| **② 服务在跑** | 有进程在监听端口 / 在后台跑循环 |
| **③ 用户可用** | 用户能在界面上操作到 |

| 子系统 | ① | ② | ③ | 说明 |
|---|---|---|---|---|
| 控制面 `er-server` | ✅ | ✅ | ✅ | Web 与 Flutter 都在用 |
| **数据面 `er-data`** | ✅ | **❌** | **❌** | `er_data::router` 只在测试里出现（G32） |
| 网格 `er-mesh` | ✅ | ⚠️ | ❌ | 只有 legacy `er-daemon` 在用（G6/G37） |
| 串流 `er-stream` | ✅ | ⚠️ | ❌ | 只有 `er-control`（legacy 主控）在用；Flutter 无纹理（G22） |
| 输入 `er-input` | ✅ | ⚠️ | ❌ | `er-hostd`/`er-agent`/`er-daemon` 在用，但 Flutter 侧没有接收方（G35） |
| 托盘 `er-client-api::tray` | ✅ | ❌ | ❌ | 只有模型，原生渲染待 Xcode（G24） |
| 自启 `autostart` | ✅ | ❌ | ❌ | **四个函数全都没有调用方**（G24） |

**为什么要这张表**：`known-gaps.md` 里写「已做」的条目，指的可能是 ① 也可能是 ③。
把三者分开之后，「已做」不再有歧义。

## 4. 造好了但还没接线的几样东西

这两样**实现完整、有用例**，但**没有生产调用方**——别以为它们在生效：

| 东西 | 在哪 | 为什么还没接 |
|---|---|---|
| `ErApi.fetchDevicePin`（G14） | `apps/client/lib/api/er_api.dart` | 拿 PIN 去和被控端 Sunshine 配对属于第 7 步，Flutter 侧还没走到（G35） |
| `verify_update_manifest`（G36） | `er-client-api` | 客户端没有「检查更新」流程 |
| `verify_self`（G30） | `er-client-api/src/integrity.rs` | **连测试都没有、零调用**；启动完整性校验还没开工 |
| `permission_snapshot`（G24） | `er-client-api` | 只有一条序列化用例；Rust 侧的权限自检走 `er-cli doctor`，这个函数没人用 |
| `PermissionsPage`（G24） | `apps/client/lib/pages/permissions_page.dart` | **从没被实例化**；它要的是**被控端**权限，而 Flutter 客户端只做主控端 |
| `LocalGate::admit`（G39） | `er-sunshine/src/gate.rs` | **只有测试在调**；入站放行走 `er-hostd` 的 `auto_approve` 布尔，「一键暂停 / 本地二次确认」都不会发生 |

两处的文档注释里都写明了这一点。**「有函数 + 有测试」不等于「在跑」。**

## 5. 这份表怎么维护

- 每一步状态变了就改这张表，并在 `docs/plan/development-master-plan.md` 记一笔；
- 新增缺口时给编号并回填到本表；
- **不要**在没跑通的情况下把 ⛔ 改成 ✅——这张表的价值就在于它现在是诚实的。
