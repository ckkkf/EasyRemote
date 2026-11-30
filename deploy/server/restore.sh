#!/usr/bin/env bash
# 控制面恢复演练（P10-T9）。
#
# 这个脚本**故意不默认执行**：恢复是破坏性操作，必须显式确认。
# 用法：CONFIRM=yes DATABASE_URL=... ./restore.sh pg-20261129T120000Z.dump
set -euo pipefail

: "${DATABASE_URL:?需要 DATABASE_URL}"
: "${1:?需要备份文件名（.dump）}"

if [ "${CONFIRM:-}" != "yes" ]; then
  echo "拒绝执行：恢复会覆盖现有数据。确认请加 CONFIRM=yes。" >&2
  exit 2
fi

DUMP="$1"
[ -f "$DUMP" ] || { echo "找不到备份：$DUMP" >&2; exit 1; }

echo "[1/3] 校验备份可读"
pg_restore --list "$DUMP" > /dev/null

echo "[2/3] 恢复到目标库（--clean 会先删对象）"
pg_restore --clean --if-exists --no-owner --no-acl --dbname "$DATABASE_URL" "$DUMP"

echo "[3/3] 校验关键表有数据"
psql "$DATABASE_URL" -c "SELECT 'users' AS t, count(*) FROM users
  UNION ALL SELECT 'devices', count(*) FROM devices
  UNION ALL SELECT 'sessions', count(*) FROM sessions
  UNION ALL SELECT 'audit_log', count(*) FROM audit_log;"

echo "恢复完成。Redis 侧按 redis-*.txt 用 redis-cli < 文件 回灌。"
