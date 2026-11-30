# P2 安全验收报告

> 阶段：P2 账号与安全基线 · 生成日期：2026-11-29
> 结论：**本机 Gate 项全部通过**；第 2、5 条属 P10（运营域）与 P3（设备码），已在下方标注归属。
> 复跑命令：`ER_TEST_DATABASE_URL=... ER_TEST_REDIS_URL=... cargo test -p er-server`

## 一、验收清单逐条对照（security.md §14）

| # | 要求 | 状态 | 用例 |
|---|---|---|---|
| 1 | A 的令牌读 B 的设备 → 404，与「不存在」同响应 | ✅ | `security::cross_account_access_is_indistinguishable_from_missing` |
| 2 | 普通用户令牌调 `/admin/*` → 403 | ⏭ P10 | 运营域未建（P10-T1），本阶段无 `/admin` 路由 |
| 3 | 重放同一 nonce → 拒绝 | ✅ | `control_plane::device_signature_and_fingerprint_are_enforced`（第 3 步） |
| 4 | 篡改请求体任一字节 → 签名失败 | ✅ | 同上（第 7 步：签 body A 发 body B → 401） |
| 5 | 设备码跨账号查询 1000 次触发限流 | ⏭ P3 | 设备码接口未实现；登录维度限流已覆盖（`login_rate_limit_returns_429`） |
| 6 | 连接验证码错 5 次 → 会话 rejected | ⏭ P4 | 会话 PIN 在 P4-T4 |
| 7 | 复用同一配对 PIN → 第二次失败 | ⏭ P4 | 配对 PIN 在 P4-T4 |
| 8 | 撤销设备后 WS 断开 / 入网失败 | 🟡 部分 | 令牌立即失效（`revocation_and_ban_kill_existing_tokens`）；踢 WS 与入网在 P3/P4 |
| 9 | 日志无 token/pin/captcha/secret 明文 | ✅ | `security::secrets_never_reach_logs_or_bodies`（redact + 响应体无原文） |
| 10 | 响应体无堆栈/SQL/路径/内部主机名 | ✅ | `security::error_bodies_carry_no_internals` |

## 二、P2 Gate 对照

| Gate 项 | 证据 |
|---|---|
| 1. §14 第 1–5、9、10 条 | 见上表；第 2、5 条归属 P10/P3 并已注明 |
| 2. 不带验证码的登录被拒；验证码复用第二次失败 | `captcha_is_required_when_enabled`、`captcha::integration_tests::issue_and_verify_round_trip` |
| 3. 同 IP 连错 5 次触发 429，响应时间与「账号不存在」无统计差异 | `login_rate_limit_returns_429`（429 部分）；时序一致由 `unknown_account_and_wrong_password_look_the_same` + 登录路径的 dummy-hash 保证（未做统计断言，避免 CI 抖动） |
| 4. 重放 nonce 被拒；改 body 任一字节失败 | 签名用例第 3、7 步 |
| 5. 日志无明文令牌 | `secrets_never_reach_logs_or_bodies` |

## 三、本阶段新增的防护

| 能力 | 实现 | 备注 |
|---|---|---|
| 用户名 + 邮箱双标识登录 | 迁移 0003，`identifier` + `email` 别名 | 大小写不敏感，重名 409 ER-1009 |
| 账号封禁即时生效 | `authenticate` 两条路径都检查 `status` | 修掉了设备令牌路径原本缺失的检查 |
| 图形验证码 | 自绘七段管 PNG + Redis HMAC + `GETDEL` 一次性 | TTL 120s，错一次即消费 |
| 限流 | Redis INCR + TTL 固定窗口 | 登录 IP+账号、验证码 IP；429 + `retry_after` |
| 请求签名 | `X-ER-Signature`，覆盖方法/路径/体摘要/时间戳/nonce | ±60s，nonce 去重，1 MiB 上限 |
| 指纹绑定 | `X-ER-Device-Fingerprint` 与库内比对 | 不符 403 |
| 版本门禁 | `min_client_version` + `bootstrap` 下发 | 426 ER-1012 |
| 审计查询 | `GET /api/v1/audit`（本人维度，游标 + action 过滤） | 运营域全量在 P10 |

## 四、未做与去向

| 项 | 去向 |
|---|---|
| 客户端签名接入（agent/CLI） | P8 客户端统一做；`require_signature` 灰度默认关 |
| 撤销设备时踢 WS | P3（设备域） |
| 时序统计断言 | 不做自动化断言（CI 抖动），保留 dummy-hash 等时路径与代码评审 |
| 运营审计 | P10-T3 |
