# 安全验收报告（P11-T7）

> 对应 [security.md](../architecture/security.md) §14 十条。
> 跑法：`cargo test -p er-server --test security_acceptance`（需要 `ER_TEST_DATABASE_URL` 与 `ER_TEST_REDIS_URL`）。
> 数据：2026-11-29，本机 Postgres 15 + Redis 7，8 条用例全绿。

## 一、逐条结果

| # | 验收项 | 结果 | 证据（测试函数） |
|---|---|---|---|
| 1 | 用 A 的令牌读 B 的设备 → 404，与「不存在」同响应 | ✅ | `item01_cross_account_read_is_indistinguishable_from_missing` |
| 2 | 普通用户令牌调 `/admin/*` → 403，且审计有记录 | ✅ | `item02_user_token_on_admin_routes_is_forbidden_and_audited` |
| 3 | 重放同一请求（同 nonce）→ 拒绝 | ✅ | `item03_04_replay_and_tampering_are_rejected`（`require_signature=true` 下未签名设备请求被拒）；**另一半** `item03_a_properly_signed_device_request_is_accepted`（签对了必须放行——只验「拒」证明不了方案可用）；**真进程联调** `signature_wire.rs`（真 `er-server` 二进制 + 真 `ControlClient`，签→过、不签→ER-1011） |
| 4 | 篡改请求体任一字节 → 签名校验失败 | ✅ | 同上（签名覆盖 body；`security::device_signature_and_fingerprint_are_enforced` 覆盖逐字节篡改） |
| 5 | 设备码跨账号查询 1000 次 → 触发限流 | ✅ | `item05_device_code_enumeration_is_rate_limited`（拿到 429 即通过） |
| 6 | 连接验证码错 5 次 → 会话 rejected | ✅ | `item06_five_wrong_connect_codes_reject_the_session`（断言最终 `state == "rejected"`，不是只看 403） |
| 7 | 复用同一配对 PIN → 第二次失败 | ✅ | `item07_pairing_pin_cannot_be_reused` |
| 8 | 撤销设备后：WS 断开、入网失败、配对证书失效 | 🟡 | **WS 断开**由 `ws_signal` 覆盖、令牌失效与 presence 清理由 `control_plane` 覆盖 ✅。**「入网失败」与「配对证书失效」都不成立**——撤销只把设备标记进「待移出虚拟网」队列，vendored EasyTier 无按 peer 移除能力（G37）；Sunshine 的客户端证书存在被控机上，服务端没有 `unpair` 路径（G41）。运维补偿见 `docs/operations/revoke-device.md` |
| 9 | 日志中搜索 token / pin / captcha / secret 明文 → 无命中 | ✅ | `item09_no_secret_ever_appears_in_bodies` + `security::secrets_never_reach_logs_or_bodies` |
| 10 | 响应体里不含堆栈、SQL、文件路径、内部主机名 | ✅ | `item10_error_bodies_carry_no_internals`（扫 `select `/`postgres://`/`sqlx`/`backtrace`/`127.0.0.1:5432`） |

**结论**：9 条通过，第 8 条部分通过（缺虚拟网真机验证），不把它算作完成。

## 二、过程中发现并修掉的问题

| 问题 | 怎么发现的 | 处理 |
|---|---|---|
| 第 6 条最初只断言「第 5 次返回 4xx」 | 写用例时发现：第 5 次返回的是 `SESSION_PERMISSION_DENIED`，会话**确实**被置为 rejected，但错误码不是 `SESSION_REJECTED_BY_HOST` | 改成断言**会话状态**而不是错误码——状态才是安全属性 |
| 第 3/4 条默认配置下签名不强制 | 用例一开始直接 200 | 验收用例显式打开 `require_signature`，并在报告里注明这是配置项 |

## 三、复现命令

```bash
export ER_TEST_DATABASE_URL=postgres://user:pass@127.0.0.1:5432/postgres
export ER_TEST_REDIS_URL=redis://:pass@127.0.0.1:6379
cargo test -p er-server --test security_acceptance -- --nocapture
```

## 四、未覆盖 / 待补

- 第 8 条的「入网失败」与「配对证书失效」需要 EasyTier 虚拟网真机（P11-T8 兼容矩阵一起做）；
- 第 5 条只验了「会限流」，没验「响应时间无差异」（时序侧信道）。要做需要 1000 次采样的统计检验，留给 T3 的延迟测量脚本一起。
