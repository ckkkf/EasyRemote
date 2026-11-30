# P1 执行计划记录（Postgres 索引与分页）

> 对应任务：P1-T13（索引补齐与执行计划）。
> 环境：PostgreSQL 15（容器 `postgres:15-alpine`），数据量为**合成压测数据**：
> users 10,000 / devices 20,000（每账号 2 台）/ sessions 50,000 / audit_log 100,000。
> 结论只用于选索引，不代表生产容量；生产容量见 P11 压测。

## 1. 结论摘要

| 查询 | 索引 | 结论 |
|---|---|---|
| 设备令牌鉴权 `devices.token_hash` | `devices_token_hash_key`（唯一） | Index Scan，0.1ms，够用 |
| 设备列表 `user_id + created_at` | `idx_devices_user_created (user_id, created_at, id)` | 改复合索引后 **Index Scan 且无 Sort** |
| 会话按 id | 主键 | Index Scan |
| 会话列表（账号 → 设备 → 会话） | `idx_sessions_host_created (host_device_id, created_at DESC, id)` | 每个 host 命中 2 行，PG 选 Bitmap + Sort（5 行），可接受 |
| 候选地址 `session_id` | `idx_candidates_session` | 空表走 Seq Scan（预期），有数据后走索引 |
| 审计 `action + at 范围` | `idx_audit_at` / `idx_audit_action_at` | 时间范围选择性高时用 `idx_audit_at` 反向扫描，过滤 196 行 |
| 刷新令牌 `jti` | 主键 | 空表 Seq Scan（预期） |

## 2. 索引调整（已并入 `migrations/0001_initial_schema.up.sql`）

| 变更 | 原因 |
|---|---|
| `idx_devices_user` → `idx_devices_user_created (user_id, created_at, id)` | 列表按 `created_at` 排序分页；原索引导致 Sort 节点。复合索引同时覆盖游标 `(created_at, id)` |
| `idx_sessions_host` → `idx_sessions_host_created (host_device_id, created_at DESC, id)` | 会话列表按创建时间倒序；DESC 索引让「取第一页」可以顺序扫描 |
| 新增 `idx_audit_action_at (action, at DESC)` | 审计按动作筛选 + 时间倒序；小基数动作时比全表时间扫描更省 |

> 迁移未发布，直接改 0001 而不是新增 0003，避免留下「建了又删」的历史。

## 3. 关键执行计划（节选）

### 3.1 设备列表（调整后）

```
Limit  (cost=0.41..11.88 rows=2) (actual time=0.111..0.118 rows=2)
  ->  Index Scan using idx_devices_user_created on devices
        Index Cond: (user_id = 'usr_...0007'::text)
Execution Time: 0.142 ms
```

无 Sort 节点；游标翻页时只需把 `(created_at, id)` 作为额外条件追加，仍是索引扫描。

### 3.2 会话列表（账号 → 设备 → 会话）

```
Limit  (cost=51.48..51.49 rows=5) (actual time=0.068..0.069 rows=5)
  ->  Sort  (Sort Key: s.created_at DESC)  Memory: 25kB
        ->  Nested Loop
              ->  Index Only Scan using idx_devices_user_created on devices d
              ->  Bitmap Heap Scan on sessions s  (host_device_id = d.id)
Execution Time: 0.107 ms
```

每个账号设备少（2 台）、每台会话少（2 条），PG 选择 Bitmap + 小排序更便宜；
如果后续出现「单设备上千会话」的账号，这里会退化为大排序，届时改用
`ORDER BY created_at DESC` 的游标查询并强制走 `idx_sessions_host_created`。

### 3.3 审计（动作 + 时间范围）

```
Limit  (cost=0.29..11.17 rows=50) (actual time=0.017..0.094 rows=50)
  ->  Index Scan Backward using idx_audit_at on audit_log
        Index Cond: (at >= '1700000050000')
        Filter: (action = 'auth.login')
        Rows Removed by Filter: 196
```

时间范围窄时走 `idx_audit_at`；动作选择性高时优化器会改用
`idx_audit_action_at`。两者并存，交给优化器选。

## 4. 复现方式

```bash
docker compose -f deploy/docker-compose.dev.yml up -d
export DATABASE_URL=postgres://easyremote:easyremote@127.0.0.1:55432/easyremote
for f in migrations/*.up.sql; do psql "$DATABASE_URL" -v ON_ERROR_STOP=1 -f "$f"; done
# 造数据与 EXPLAIN 语句见本文件第 2、3 节
```

## 5. 待办

- 游标分页的 SQL 形态（`WHERE (created_at, id) < ($1, $2)`）在 P1-T6 落地后，用同样数据量再跑一次 EXPLAIN。
- 生产前用真实分布复核一次（P11）。
