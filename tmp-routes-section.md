## 附录：完整路由表（按鉴权级别分组）

> 这张表与 `crates/er-server/src/routes/mod.rs` 的 `*_routes()` 函数一一对应。
> **新增端点时必须同时改这里**——`scripts/check-routes-doc.sh` 会对表（缺一条即红）。

### 公开（无令牌）

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/api/v1/healthz` | 健康检查：数据库/Redis 探针 |
| GET | `/api/v1/version` | 当前版本与最低支持版本 |
| GET | `/api/v1/update` | 更新清单（按 `x-er-platform` 与灰度比例） |
| GET | `/api/v1/config` | 客户端需要的公开配置 |
| GET | `/api/v1/bootstrap` | 服务端接入点与 TLS pins |
| GET | `/metrics` | Prometheus 抓取点（只暴露计数，不含凭据） |

### 内部运维（`x-er-internal-token`）

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/internal/network/pending-removals` | 待移出虚拟网的设备 |
| POST | `/internal/network/pending-removals/ack` | 确认已移出 |

### 用户域（用户令牌）

| 方法 | 路径 | 说明 |
|---|---|---|
| POST | `/api/v1/auth/captcha` | 下发图形验证码（一次性，TTL 120s） |
| POST | `/api/v1/auth/register` | 注册 |
| POST | `/api/v1/auth/login` | 登录 |
| POST | `/api/v1/auth/refresh` | 刷新令牌（轮换 + 复用检测） |
| POST | `/api/v1/auth/logout` | 退出 |
| GET | `/api/v1/me` | 当前账号 |
| GET | `/api/v1/audit` | 本人审计流水（游标分页） |
| GET | `/api/v1/client/bootstrap` | 客户端聚合下发（接入点/入网/版本/权益） |
| POST | `/api/v1/client/posture` | 客户端上报安全姿态 |
| POST | `/api/v1/networks/rotate` | 轮换账号虚拟网密钥（版本 +1 并踢在线设备） |

### 运营域（`ad1.` 运营令牌，**不复用**用户/设备令牌）

| 方法 | 路径 | 说明 |
|---|---|---|
| POST | `/admin/session` | 用引导令牌换 30 分钟运营令牌 |
| GET | `/admin/users/:id` | 查用户 |
| POST | `/admin/users/:id/:action` | 封禁 / 解封（`ban` / `unban`） |
| POST | `/admin/devices/:id/revoke` | 强制撤销设备 |
| GET | `/admin/sessions` | 会话全量查询（游标） |
| GET | `/admin/audit` | 审计全量查询（游标 + action 过滤） |
| POST | `/admin/version` | 发布版本策略 |
| POST | `/admin/releases` | 发布更新产物 |
| POST | `/admin/switches` | 运行期开关（如一键关无人值守） |

### 设备与会话域（设备令牌或用户令牌，鉴权在 handler 内按端点判定）

| 方法 | 路径 | 说明 |
|---|---|---|
| POST | `/api/v1/devices` | 注册设备（注册后不再允许换公钥） |
| GET | `/api/v1/devices` | 列本人设备（游标分页；设备令牌只能看到自己） |
| GET | `/api/v1/devices/:id` | 查设备 |
| PATCH | `/api/v1/devices/:id` | 改名字/能力 |
| DELETE | `/api/v1/devices/:id` | 移除设备 |
| GET | `/api/v1/devices/code/:code` | 按 9 位设备码解析（仅同账号） |
| PATCH | `/api/v1/devices/:id/policy` | 连接策略：`password` / `unattended` / `approval` |
| POST | `/api/v1/devices/:id/pin` | 被控端上报配对 PIN（TTL 120s） |
| GET | `/api/v1/devices/:id/pin` | 主控端取用 PIN（一次性；没有则 ER-2012） |
| POST | `/api/v1/devices/:id/revoke` | 撤销自己的设备 |
| POST | `/api/v1/pairings` | 发起配对（6 位码，TTL 300s，5 次上限） |
| POST | `/api/v1/pairings/confirm` | 确认配对 |
| POST | `/api/v1/sessions` | 建会话（自动放行或等批准） |
| GET | `/api/v1/sessions` | 列本人会话（游标分页） |
| GET | `/api/v1/sessions/:id` | 查会话 |
| POST | `/api/v1/sessions/:id/approve` | 被控端批准（可带连接码） |
| POST | `/api/v1/sessions/:id/verify` | 提交连接验证码 |
| POST | `/api/v1/sessions/:id/active` | 标记会话已建立 |
| POST | `/api/v1/sessions/:id/deny` | 拒绝 |
| POST | `/api/v1/sessions/:id/end` | 结束（幂等） |
| GET | `/api/v1/sessions/:id/connect` | 一次性建连参数（取一次即焚） |
| POST | `/api/v1/sessions/:id/data-token` | 签发数据通道令牌（`dt1.`） |
| GET | `/api/v1/sessions/:id/data-secret` | 取数据通道密钥 |
| POST | `/api/v1/sessions/:id/path` | 上报实际选路（direct/relay） |
| GET | `/api/v1/sessions/:id/candidates` | 取对端候选 |
| POST | `/api/v1/sessions/:id/candidates` | 提交本端候选 |
| POST | `/api/v1/sessions/:id/relay` | 申请中继分配 |
| GET | `/api/v1/sessions/:id/media` | 浏览器主控端的 WebSocket 媒体桥 |
| GET | `/api/v1/sessions/:id/media/stats` | 媒体桥统计 |
| GET | `/api/v1/ws` | 信令 WebSocket（Hello 认证） |
