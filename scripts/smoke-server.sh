#!/usr/bin/env bash
# 真二进制冒烟（2026-11-30）。
#
# 为什么单独有这个：`cargo test` 证明的是「函数对」，它不会用**配置文件**起一个真进程、
# 真的连一次 Postgres/Redis、真的走一遍 HTTP 栈。这条补的就是那一段。
#
# 用法：
#   ER_TEST_DATABASE_URL=... ER_TEST_REDIS_URL=... ./scripts/smoke-server.sh
# 退出码：0 = 全部符合预期；1 = 有不符合的（会打印实际值）。
set -uo pipefail

cd "$(dirname "$0")/.."

: "${ER_TEST_DATABASE_URL:?需要 ER_TEST_DATABASE_URL}"
: "${ER_TEST_REDIS_URL:?需要 ER_TEST_REDIS_URL}"

PORT="${SMOKE_PORT:-18787}"
CFG="$(mktemp -t er-smoke-XXXXXX.json)"
LOG="$(mktemp -t er-smoke-XXXXXX.log)"
fail=0

cleanup() {
  if [ -n "${PID:-}" ] && kill -0 "$PID" 2>/dev/null; then
    kill "$PID" 2>/dev/null || true
    wait "$PID" 2>/dev/null || true
  fi
  rm -f "$CFG"
}
trap cleanup EXIT

echo "1/4 构建 er-server"
cargo build -q -p er-server --bin er-server || { echo '  ❌ 构建失败'; exit 1; }

echo "2/4 写配置并起进程"
python3 - "$CFG" "$PORT" <<'PY'
import json, os, sys
path, port = sys.argv[1], sys.argv[2]
cfg = {
    "bind": f"127.0.0.1:{port}",
    "database_url": os.environ["ER_TEST_DATABASE_URL"],
    "redis_url": os.environ["ER_TEST_REDIS_URL"],
    "jwt_secret": "smoke-jwt-secret-change-me-32-bytes-xx",
    "ticket_secret": "smoke-ticket-secret-change-me-32-byte",
    "relay_bind": "127.0.0.1:13479",
    "relay_endpoint": "127.0.0.1:13479",
    "relay_enabled": False,
    "log_level": "warn",
}
json.dump(cfg, open(path, "w"))
PY

./target/debug/er-server --config "$CFG" >"$LOG" 2>&1 &
PID=$!

# 最多等 15 秒，看到 healthz 200 就走。
for _ in $(seq 1 30); do
  code=$(curl -sS -m 2 -o /dev/null -w '%{http_code}' "http://127.0.0.1:$PORT/api/v1/healthz" 2>/dev/null || true)
  [ "$code" = "200" ] && break
  sleep 0.5
done
if [ "${code:-}" != "200" ]; then
  echo "  ❌ 进程没起来（最后一次 healthz = ${code:-无}）"
  tail -20 "$LOG"
  exit 1
fi

echo "3/4 探端点"
check() {
  local path="$1" want="$2"
  local got
  got=$(curl -sS -m 5 -o /dev/null -w '%{http_code}' "http://127.0.0.1:$PORT$path")
  if [ "$got" = "$want" ]; then
    echo "  ✅ $path → $got"
  else
    echo "  ❌ $path → $got（期望 $want）"
    fail=1
  fi
}

check /api/v1/healthz 200
check /api/v1/version 200
check /api/v1/bootstrap 200
check /metrics 200
check /api/v1/me 401
check /api/v1/client/bootstrap 401
check /admin/users/x 403
check /api/v1/nonexistent 404

echo "4/4 看响应形状"
body=$(curl -sS -m 5 "http://127.0.0.1:$PORT/api/v1/bootstrap")
missing=$(python3 -c 'import json,sys;d=json.load(sys.stdin);need={"api_version","min_client_version","tls_pins","update_url"};print(",".join(sorted(need-set(d))))' <<<"$body")
if [ -n "$missing" ]; then
  echo "  ❌ bootstrap 少了字段：$missing"
  fail=1
else
  echo "  ✅ bootstrap 四个字段齐全"
fi

metrics=$(curl -sS -m 5 "http://127.0.0.1:$PORT/metrics")
if grep -q '^er_uptime_seconds' <<<"$metrics"; then
  echo "  ✅ /metrics 里有 er_uptime_seconds"
else
  echo "  ❌ /metrics 里没有 er_uptime_seconds"
  fail=1
fi

if [ "$fail" -ne 0 ]; then
  echo ""
  echo "冒烟失败。进程日志：$LOG"
  exit 1
fi

echo ""
echo "✅ 冒烟通过"
