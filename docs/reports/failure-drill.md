# 故障演练记录（P11-T9）

> 日期：2026-11-29 · 环境：本机 Postgres 15 + Redis 7（docker）
> 自动化：`cargo test -p er-server --test failure_drill`（3 条，10.6s）
> 容器级演练：`scripts/drill.sh`（真停容器，需要部署环境）

## 一、演练项与结果

| # | 场景 | 期望 | 实际 | 结论 |
|---|---|---|---|---|
| 1 | Postgres 不可用 | `/api/v1/healthz` **503**，`database=unavailable` | 503 + `unavailable` | ✅ |
| 2 | Postgres 不可用时的业务接口 | 5xx（**不能**返回 200 空列表） | 5xx | ✅ |
| 3 | Redis 不可用 | 启动**明确失败**，且不挂住 | 10s 内返回错误 | ✅（修复后，见 §2） |
| 4 | 响应体泄露检查 | 无 `postgres://`/`sqlx`/`backtrace`/`127.0.0.1:1` | 无命中 | ✅ |

## 二、演练发现并修复的问题

**问题**：Redis 指向死端口时，服务端启动**挂住 60 秒以上**才失败。

原因：`Redis::connect` 虽然给 `ConnectionManagerConfig` 设了 5s 连接超时与 2 次重试，
但 **ConnectionManager 在首次连接阶段会自己继续重试**，配置项只约束建连之后的命令重试。

修法：在 `ConnectionManager::new_with_config` 外面再套一层 `tokio::time::timeout(10s)`，
超时映射成明确的 `InternalStorage` 错误。修完实测 **10.6s 内失败**。

为什么这个修复重要：k8s 的 startupProbe 下，挂 60s 会让滚动发布卡在「新 Pod 一直不 Ready」，
运维看到的是「发布卡住」而不是「Redis 连不上」——诊断成本高一个量级。

## 三、为什么用「死端口」而不是真杀容器做自动化

- 效果等价：连接被拒 = 依赖不可用；
- **不污染**并行跑的其它用例（本仓库测试共用一个 Redis 实例）；
- 真杀容器的演练放在 `scripts/drill.sh`，在部署环境跑，脚本会把原始响应存档。

## 四、未覆盖

- **杀 relay**：需要真实 relay 进程与虚拟网（P11-T1 两机联调一起做）；
- **滚动重启对客户端的影响**：需要真实客户端（P8 纹理插件完成后）。
