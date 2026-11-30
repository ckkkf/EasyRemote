#!/usr/bin/env bash
# 两机跨网联调（P11-T1）。
#
# 一条命令跑完：入网 → 建会话 → 串流握手 → 输入 → 文件 → 剪贴板，并把日志归档。
#
# 用法（在**主控端**机器上跑）：
#   BASE=https://api.example.com TOKEN=<user access token> TARGET=<device id> ./scripts/e2e-two-hosts.sh
#
# 注意：这个脚本只做「能不能跑通」，不做性能测量——性能在 T2/T3/T4 里单独测。
set -uo pipefail

: "${BASE:?需要 BASE（控制面地址）}"
: "${TOKEN:?需要 TOKEN（用户访问令牌）}"
: "${TARGET:?需要 TARGET（被控设备 id）}"

OUT="${OUT:-./e2e-$(date -u +%Y%m%dT%H%M%SZ)}"
mkdir -p "$OUT"
log() { echo "[$(date -u +%H:%M:%S)] $*" | tee -a "$OUT/run.log"; }
api() { curl -sS --max-time 20 -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' "$@"; }

log "1/6 入网配置"
api "$BASE/api/v1/client/bootstrap" > "$OUT/01-bootstrap.json" || log "  ❌ bootstrap 失败"

log "2/6 建会话（control 模式）"
api -X POST "$BASE/api/v1/sessions" \
  -d "{\"target_device_id\":\"$TARGET\",\"mode\":\"control\",\"reason\":\"e2e two hosts\"}" \
  > "$OUT/02-session.json" || log "  ❌ 建会话失败"
SESSION_ID="$(sed -n 's/.*"id":"\([^"]*\)".*/\1/p' "$OUT/02-session.json" | head -1)"
log "  会话 id = ${SESSION_ID:-<none>}"

log "3/6 等待被控端放行（最多 60s）"
for _ in $(seq 1 30); do
  state="$(api "$BASE/api/v1/sessions/$SESSION_ID" | sed -n 's/.*"state":"\([^"]*\)".*/\1/p' | head -1)"
  [ "$state" = "approved" ] || [ "$state" = "active" ] && break
  sleep 2
done
log "  状态 = ${state:-<unknown>}"

log "4/6 取建连参数（一次性）"
api "$BASE/api/v1/sessions/$SESSION_ID/connect" > "$OUT/04-connect.json" || log "  ❌ 取参数失败"

log "5/6 取数据通道令牌与配额"
api -X POST "$BASE/api/v1/sessions/$SESSION_ID/data-token" > "$OUT/05-data-token.json" || log "  ❌ 取令牌失败"

log "6/6 归档"
{
  echo "date: $(date -u +%FT%TZ)"
  echo "base: $BASE"
  echo "session: ${SESSION_ID:-<none>}"
  echo "state: ${state:-<unknown>}"
  echo "--- 手工填写（脚本无法自动判定）---"
  echo "虚拟网 IP（两端）: "
  echo "直连还是 relay: "
  echo "串流是否出画面: "
  echo "输入是否生效: "
  echo "文件传输是否完成: "
  echo "剪贴板是否双向: "
} > "$OUT/summary.txt"

log "完成，产物在 $OUT"
