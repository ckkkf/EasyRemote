#!/usr/bin/env bash
# 测试 schema 守卫（2026-11-30）：跑集成测试前看一眼堆了多少 schema，太多了先清。
#
# 为什么需要：`Db::for_test` 每个用例建一个 schema，跑完不删。堆到几千个之后
# 迁移开始失败，表现为**一堆用例同时红**，而报错是 `database migration failed`——
# 看起来像 flaky，其实是环境脏了（2026-11-30 踩过一次：5060 个 schema，13 个用例红）。
#
# 用法（由 verify-all.sh 在 Rust 测试前调用）：
#   ER_TEST_DATABASE_URL=... ER_PG_CONTAINER=pgsql_server ./scripts/guard-test-schemas.sh
#
# 行为：
#   - 数不清（没 psql 也没 docker）→ 打印提示，**不阻塞**（守卫不该让自检失败）
#   - 超过阈值（默认 1500）→ 调 clean-test-schemas.sh 清掉
#   - 没超 → 什么都不做
set -uo pipefail

cd "$(dirname "$0")/.."

THRESHOLD="${ER_TEST_SCHEMA_THRESHOLD:-1500}"
if [ -z "${ER_TEST_DATABASE_URL:-}" ]; then
  echo "  ℹ️  没有 ER_TEST_DATABASE_URL，跳过 schema 守卫"
  exit 0
fi

if [ -n "${ER_PG_CONTAINER:-}" ]; then
  run_psql() { docker exec -i "$ER_PG_CONTAINER" psql "$ER_TEST_DATABASE_URL" -t -A -v ON_ERROR_STOP=1 "$@" 2>/dev/null; }
elif command -v psql >/dev/null 2>&1; then
  run_psql() { psql "$ER_TEST_DATABASE_URL" -t -A -v ON_ERROR_STOP=1 "$@" 2>/dev/null; }
else
  echo "  ℹ️  没有 psql 也没有 ER_PG_CONTAINER，跳过 schema 守卫"
  exit 0
fi

count=$(run_psql -c "SELECT count(*) FROM information_schema.schemata WHERE schema_name LIKE 't\_%';" | tr -d "[:space:]")
if [ -z "${count:-}" ]; then
  echo "  ℹ️  连不上测试库，跳过 schema 守卫"
  exit 0
fi

if [ "$count" -lt "$THRESHOLD" ]; then
  echo "  ℹ️  测试 schema $count 个（阈值 $THRESHOLD），不需要清理"
  exit 0
fi

echo "  ⚠️  测试 schema 已堆到 $count 个（阈值 $THRESHOLD），先清理再跑测试"
ER_PG_CONTAINER="${ER_PG_CONTAINER:-}" DATABASE_URL="$ER_TEST_DATABASE_URL" \
  bash scripts/clean-test-schemas.sh 50 | tail -1
