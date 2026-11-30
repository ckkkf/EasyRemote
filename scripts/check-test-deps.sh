#!/usr/bin/env bash
# 测试依赖预检（2026-11-30）。
#
# 为什么需要：Postgres 容器崩过一次（`Exited (255)`），结果 13 个用例报
# `cannot open database`——看起来像代码坏了，其实环境没起来。
# 这个脚本在跑测试**之前**就说清楚是哪一边的问题。
#
# 检查两样：
#   1. `ER_TEST_DATABASE_URL` 指向的 Postgres 端口能不能连；
#   2. `ER_TEST_REDIS_URL` 指向的 Redis 端口能不能连。
# 任一不通 → 打印可执行的修复命令并退出 1。
#
# 没有设置这两个变量时**不阻塞**：有些环境只跑不需要数据库的检查。
set -uo pipefail

cd "$(dirname "$0")/.."

fail=0

# 从 URL 里抠 host:port（形如 postgres://user:pass@host:port/db）。
hostport_of() {
  local url="$1"
  local rest="${url#*://}"          # 去掉 scheme
  rest="${rest#*@}"                 # 去掉 user:pass@
  echo "${rest%%/*}"                # 去掉 /db
}

check_port() {
  local label="$1" url="$2" hint="$3"
  if [ -z "$url" ]; then
    echo "  ℹ️  $label：没有配置，跳过"
    return 0
  fi
  local hostport; hostport="$(hostport_of "$url")"
  local host="${hostport%:*}" port="${hostport##*:}"
  if (exec 3<>"/dev/tcp/$host/$port") 2>/dev/null; then
    echo "  ✅ $label：$host:$port 可连"
    return 0
  fi
  echo "  ❌ $label：$host:$port 连不上"
  echo "     $hint"
  return 1
}

check_port "Postgres" "${ER_TEST_DATABASE_URL:-}" \
  "修复：docker start ${ER_PG_CONTAINER:-pgsql_server}（或确认容器名/端口）" || fail=1
check_port "Redis" "${ER_TEST_REDIS_URL:-}" \
  "修复：docker start redis_server（或确认端口）" || fail=1

if [ "$fail" -ne 0 ]; then
  echo ""
  echo "测试依赖没准备好。**这不是代码问题**——先起依赖再跑。"
  exit 1
fi
