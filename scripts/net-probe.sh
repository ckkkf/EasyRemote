#!/usr/bin/env bash
# 网络实测脚本（P5-T9）：对目标虚拟 IP 采样 RTT/丢包，并记录会话上报的选路。
#
# 用法：
#   ./scripts/net-probe.sh <virtual-ip> [次数] [会话 id]
#
# 输出：JSON Lines，一行一次采样，直接贴进 docs/reports/p5-network.md。
set -euo pipefail

TARGET="${1:?usage: net-probe.sh <virtual-ip> [count] [session-id]}"
COUNT="${2:-10}"
SESSION="${3:-}"

if ! command -v ping >/dev/null 2>&1; then
  echo '{"error":"ping not found"}' >&2
  exit 1
fi

for i in $(seq 1 "$COUNT"); do
  rtt=$(ping -c 1 -W 2 "$TARGET" 2>/dev/null | awk -F'time=' '/time=/{split($2,a," "); print a[1]}')
  if [ -z "$rtt" ]; then
    printf '{"seq":%d,"target":"%s","ok":false,"session":"%s"}\n' "$i" "$TARGET" "$SESSION"
  else
    printf '{"seq":%d,"target":"%s","ok":true,"rtt_ms":%s,"session":"%s"}\n' "$i" "$TARGET" "$rtt" "$SESSION"
  fi
  sleep 0.2
done
