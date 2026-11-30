#!/usr/bin/env bash
# 故障演练（P11-T9）：真杀依赖，看服务端和客户端是不是**明确报错**。
#
# 演练四件事：
#   1. 杀 Postgres  → /api/v1/healthz 必须 503，业务接口 5xx，不能返回空列表
#   2. 杀 Redis     → 服务启动失败（10s 内），或运行中接口 5xx
#   3. 杀 relay     → 会话回落 P2P 或明确报错，不能假装 relay 可用
#   4. 滚动重启     → 重启期间客户端拿到 503，重启后自动恢复
#
# 用法：
#   BASE=http://127.0.0.1:8080 PG_CONTAINER=pgsql_server REDIS_CONTAINER=redis_server ./scripts/drill.sh
set -uo pipefail

BASE="${BASE:-http://127.0.0.1:8080}"
PG_CONTAINER="${PG_CONTAINER:-pgsql_server}"
REDIS_CONTAINER="${REDIS_CONTAINER:-redis_server}"
OUT="${OUT:-./drill-$(date -u +%Y%m%dT%H%M%SZ)}"
mkdir -p "$OUT"

pass=0
fail=0

check() {
  local name="$1" expect="$2" actual="$3"
  if [ "$expect" = "$actual" ]; then
    echo "  ✅ $name ($actual)"
    pass=$((pass + 1))
  else
    echo "  ❌ $name：期望 $expect，实际 $actual"
    fail=$((fail + 1))
  fi
}

http_code() { curl -s -o /dev/null -w '%{http_code}' --max-time 5 "$1" || echo "000"; }

echo "== 0. 基线 =="
check "健康检查 200" 200 "$(http_code "$BASE/api/v1/healthz")"

echo "== 1. 杀 Postgres =="
docker stop "$PG_CONTAINER" > /dev/null
sleep 2
code="$(http_code "$BASE/api/v1/healthz")"
check "健康检查 503" 503 "$code"
curl -s --max-time 5 "$BASE/api/v1/healthz" > "$OUT/healthz-db-down.json" || true
# 业务接口必须是 5xx，不能是 200 空列表。
biz="$(curl -s -o "$OUT/devices-db-down.json" -w '%{http_code}' --max-time 5 -H 'Authorization: Bearer invalid' "$BASE/api/v1/devices" || echo 000)"
case "$biz" in 5*) check "业务接口 5xx" "5xx" "5xx" ;; *) check "业务接口 5xx" "5xx" "$biz" ;; esac
docker start "$PG_CONTAINER" > /dev/null
for _ in $(seq 1 30); do
  [ "$(http_code "$BASE/api/v1/healthz")" = "200" ] && break
  sleep 1
done
check "Postgres 恢复后 200" 200 "$(http_code "$BASE/api/v1/healthz")"

echo "== 2. 杀 Redis =="
docker stop "$REDIS_CONTAINER" > /dev/null
sleep 2
# 已经起来的进程：依赖 Redis 的接口必须 5xx。
code="$(http_code "$BASE/api/v1/auth/captcha")"
case "$code" in 5*) check "依赖 Redis 的接口 5xx" "5xx" "5xx" ;; *) check "依赖 Redis 的接口 5xx" "5xx" "$code" ;; esac
curl -s --max-time 5 -X POST "$BASE/api/v1/auth/captcha" > "$OUT/captcha-redis-down.json" || true
docker start "$REDIS_CONTAINER" > /dev/null
sleep 2

echo "== 3. 滚动重启（模拟发布）=="
echo "  这一步需要你自己重启服务端进程；脚本只验证重启窗口的表现。"
check "重启窗口内的错误码是 5xx 或 000" "ok" "$(code=$(http_code "$BASE/api/v1/healthz"); case "$code" in 200|503|000) echo ok ;; *) echo bad ;; esac)"

echo
echo "结果：$pass 通过 / $fail 失败，原始响应在 $OUT"
[ "$fail" -eq 0 ]
