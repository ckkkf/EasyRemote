#!/usr/bin/env bash
# 清理测试留下的 Postgres schema。
#
# 背景：`Db::for_test` 每个用例建一个 schema（`t_<随机>`），跑完不删。
# 跑几十轮之后库里会堆到几千个，最终表现为 `cannot open database`。
#
# 用法：
#   DATABASE_URL=postgres://... ./scripts/clean-test-schemas.sh [批大小]
#   ER_PG_CONTAINER=pgsql_server DATABASE_URL=... ./scripts/clean-test-schemas.sh
#   （本机没装 psql 时用 ER_PG_CONTAINER 走 docker exec）
set -uo pipefail

: "${DATABASE_URL:?需要 DATABASE_URL}"
BATCH="${1:-20}"

if [ -n "${ER_PG_CONTAINER:-}" ]; then
  run_psql() { docker exec -i "$ER_PG_CONTAINER" psql "$DATABASE_URL" -t -A -v ON_ERROR_STOP=1 "$@"; }
else
  run_psql() { psql "$DATABASE_URL" -t -A -v ON_ERROR_STOP=1 "$@"; }
fi

# 剩余待删的 schema 数（只认 t_ 前缀）。
count_left() {
  run_psql -c "SELECT count(*) FROM information_schema.schemata WHERE schema_name LIKE 't\\_%';" 2>/dev/null | tr -d '[:space:]'
}

before=$(count_left)
echo "清理前：$before 个测试 schema"

# 一次 drop 太多会撞 max_locks_per_transaction（out of shared memory），所以按批删。
total=0
while true; do
  left=$(count_left)
  [ "${left:-0}" -eq 0 ] && break
  run_psql >/dev/null 2>&1 <<SQL
DO \$\$
DECLARE s text;
BEGIN
  FOR s IN SELECT schema_name FROM information_schema.schemata
           WHERE schema_name LIKE 't\\_%' ORDER BY 1 LIMIT $BATCH LOOP
    EXECUTE format('DROP SCHEMA IF EXISTS %I CASCADE', s);
  END LOOP;
END \$\$;
SQL
  after=$(count_left)
  dropped=$((left - after))
  total=$((total + dropped))
  if [ "$dropped" -le 0 ]; then
    echo "没有进展，停止（剩余 $after）" >&2
    break
  fi
  echo "已删除 $total 个…（剩余 $after）"
done

echo "完成：共删除 $total 个测试 schema"
