#!/usr/bin/env bash
# 长跑压测 + 内存采样。
#
# 为什么单独成脚本：上一轮手工跑压测时，采样循环写在一次性的命令里，
# 工具调用一超时采样就丢了，最后只剩「压测后 8 MB」这种没意义的数。
# 现在采样写文件、压测可后台跑，**不依赖调用方是否还活着**。
#
# 用法：
#   ./scripts/soak.sh 1000 420              # 1000 连接跑 420 秒（前台）
#   ./scripts/soak.sh 1000 420 --background # 后台跑，立刻返回
#   ./scripts/soak.sh --report              # 打印上一次的 RSS 曲线与结论
#
# 产物：
#   /tmp/er-soak-rss.csv     每 15 秒一行：elapsed_s,rss_mb
#   /tmp/er-soak-load.log    压测工具输出（含 JSON 汇总）
#   /tmp/er-soak-server.log  服务端日志
set -uo pipefail

cd "$(dirname "$0")/.."
CONFIG="${ER_SOAK_CONFIG:-/tmp/er-load-config.json}"
HTTP="${ER_SOAK_HTTP:-http://127.0.0.1:19090}"
WS="${ER_SOAK_WS:-ws://127.0.0.1:19090}"
RSS_CSV=/tmp/er-soak-rss.csv
LOAD_LOG=/tmp/er-soak-load.log
SERVER_LOG=/tmp/er-soak-server.log

if [ "${1:-}" = "--report" ]; then
  # 只调用 soak-summary.py，不在这里再算一遍——同一组数字有两份算法就会漂。
  # （以前这里用 awk 算「首/末/峰值」，加了探活与 WARN 统计之后就对不上了。）
  exec python3 "$(dirname "$0")/soak-summary.py" "$RSS_CSV"
fi

CONNS="${1:?用法: soak.sh <connections> <seconds> [--background]}"
SECS="${2:?用法: soak.sh <connections> <seconds> [--background]}"
BACKGROUND="${3:-}"

run_soak() {
  pkill -f 'er-server --config' 2>/dev/null || true
  pkill -f 'er-loadtest' 2>/dev/null || true
  sleep 1
  ./target/release/er-server --config "$CONFIG" > "$SERVER_LOG" 2>&1 &
  local server_pid=$!
  for _ in $(seq 1 40); do curl -sf "$HTTP/api/v1/healthz" >/dev/null 2>&1 && break; sleep 0.5; done
  if ! curl -sf "$HTTP/api/v1/healthz" >/dev/null 2>&1; then
    echo "服务端没起来"; tail -5 "$SERVER_LOG"; kill $server_pid 2>/dev/null; return 1
  fi
  ./target/release/er-loadtest --connections "$CONNS" --hold-secs "$SECS" --soak-secs "$SECS" \
    --http "$HTTP" --ws "$WS" > "$LOAD_LOG" 2>&1 &
  local load_pid=$!

  echo "elapsed_s,rss_mb" > "$RSS_CSV"
  local elapsed=0
  while kill -0 $load_pid 2>/dev/null; do
    sleep 15
    elapsed=$((elapsed + 15))
    if ! kill -0 $server_pid 2>/dev/null; then
      echo "$elapsed,DEAD" >> "$RSS_CSV"
      break
    fi
    local rss=$(ps -o rss= -p $server_pid 2>/dev/null | tr -d " ")
    echo "$elapsed,$((rss/1024))" >> "$RSS_CSV"
  done
  wait $load_pid 2>/dev/null || true
  kill $server_pid 2>/dev/null || true
  echo "--- 采样曲线 ---"
  "$0" --report
  echo "--- 压测汇总 ---"
  grep -E '"(connections_ok|connections_failed|p50|p95|p99|max)"' "$LOAD_LOG" | head -12
}

if [ "$BACKGROUND" = "--background" ]; then
  # **必须脱离调用方的进程组**：只 nohup 挡不住 SIGTERM——
  # 调用方（终端、CI、自动化工具）超时被杀时，整组都会收到 SIGTERM，
  # 压测跑到一半就静默消失（本脚本第一次跑 8 小时就是这么死的：
  # 采样停在 2100s，三个进程同时不见，日志里一行错误都没有）。
  # macOS 没有 setsid 命令，用 python 的 start_new_session（等价于 setsid）。
  python3 - "$0" "$CONNS" "$SECS" <<'PY'
import subprocess, sys, os
script, conns, secs = sys.argv[1], sys.argv[2], sys.argv[3]
log = open("/tmp/er-soak-run.log", "wb")
proc = subprocess.Popen(
    [script, conns, secs],
    stdout=log, stderr=subprocess.STDOUT,
    start_new_session=True,   # ← 关键：新会话，不继承调用方的进程组
)
print(f"已在后台启动（独立会话）：pid={proc.pid}")
PY
  echo "（./scripts/soak.sh --report 看进度；pgrep -f 'soak.sh' 确认存活）"
else
  run_soak
fi
