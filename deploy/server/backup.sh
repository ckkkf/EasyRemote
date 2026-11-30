#!/usr/bin/env bash
# 控制面备份（P10-T9）。
#
# 备份什么：
#   * Postgres 全量（业务真相：用户、设备、会话、审计、版本策略、产物）；
#   * Redis 里**必须留**的东西：数据通道密钥（er:data:*）与运行期开关（er:config:*）。
#     其它键（presence、ratelimit、captcha）都是可重建的临时状态，不备份。
#
# 用法：BACKUP_DIR=/var/backups/easyremote ./backup.sh
set -euo pipefail

: "${DATABASE_URL:?需要 DATABASE_URL（postgres://user:pass@host:port/db）}"
: "${REDIS_URL:?需要 REDIS_URL（redis://:pass@host:port）}"

BACKUP_DIR="${BACKUP_DIR:-./backups}"
STAMP="$(date -u +%Y%m%dT%H%M%SZ)"
mkdir -p "$BACKUP_DIR"

echo "[1/3] Postgres 全量备份 → $BACKUP_DIR/pg-$STAMP.dump"
pg_dump --format=custom --no-owner --no-acl "$DATABASE_URL" > "$BACKUP_DIR/pg-$STAMP.dump"

echo "[2/3] Redis 关键键备份"
# 只导 er:data:* 与 er:config:*：其余是缓存，恢复后自然重建。
redis-cli -u "$REDIS_URL" --scan --pattern 'er:data:*'   > "$BACKUP_DIR/redis-data-keys-$STAMP.txt"
redis-cli -u "$REDIS_URL" --scan --pattern 'er:config:*' > "$BACKUP_DIR/redis-config-keys-$STAMP.txt"
: > "$BACKUP_DIR/redis-$STAMP.txt"
while read -r key; do
  [ -z "$key" ] && continue
  ttl="$(redis-cli -u "$REDIS_URL" TTL "$key")"
  value="$(redis-cli -u "$REDIS_URL" --raw GET "$key")"
  printf 'SET %s %s EX %s\n' "$key" "$value" "$([ "$ttl" -gt 0 ] && echo "$ttl" || echo 31536000)" >> "$BACKUP_DIR/redis-$STAMP.txt"
done < <(cat "$BACKUP_DIR"/redis-*-keys-$STAMP.txt)

echo "[3/3] 校验"
# 备份不校验等于没备份：用 pg_restore --list 读一遍目录。
pg_restore --list "$BACKUP_DIR/pg-$STAMP.dump" > /dev/null
echo "OK: $BACKUP_DIR/pg-$STAMP.dump ($(du -h "$BACKUP_DIR/pg-$STAMP.dump" | cut -f1)), redis-$STAMP.txt"
echo "记得把备份拷到异地：本地备份挡不住磁盘故障。"
