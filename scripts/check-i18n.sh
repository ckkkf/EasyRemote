#!/usr/bin/env bash
# i18n 一致性（G33）：zh-CN 与 en-US 的 key 必须完全一致。
#
# 为什么需要：文案表是两份手写的文件，加中文忘了加英文，界面上就会出现 key
# （因为没有对应文案时 t() 回落到 key 本身）。这类缺口只有对表才能发现。
set -uo pipefail

cd "$(dirname "$0")/.."

ZH=apps/web/src/i18n/zh-CN.ts
EN=apps/web/src/i18n/en-US.ts

for f in "$ZH" "$EN"; do
  if [ ! -f "$f" ]; then echo "缺少 $f" >&2; exit 1; fi
done

# 取 key 之前先剥掉行注释：注释掉的条目不算数。
# （2026-11-30：把一条英文注释掉，这个脚本仍报「一致」。
#   那次是 tsc 兜住的——enUS 的类型是 Record<MessageKey, string>，
#   少一个 key 会 TS2741。但这里也应该先报出来，TS 的错误信息不好读。）
strip_comments() {
  sed 's://.*::' "$1"
}

# 取形如 'nav.devices': 的 key
zh_keys=$(strip_comments "$ZH" | grep -oE "'[a-zA-Z0-9_.]+':" | tr -d "':" | sort -u)
en_keys=$(strip_comments "$EN" | grep -oE "'[a-zA-Z0-9_.]+':" | tr -d "':" | sort -u)

echo "中文 $(echo "$zh_keys" | wc -l | tr -d ' ') 条，英文 $(echo "$en_keys" | wc -l | tr -d ' ') 条"

missing=$(comm -23 <(echo "$zh_keys") <(echo "$en_keys"))
if [ -n "$missing" ]; then
  echo "❌ 中文有、英文缺："
  echo "$missing" | sed "s/^/    /"
  exit 1
fi

extra=$(comm -13 <(echo "$zh_keys") <(echo "$en_keys"))
if [ -n "$extra" ]; then
  echo "❌ 英文有、中文缺："
  echo "$extra" | sed "s/^/    /"
  exit 1
fi

# 值不能是空串或占位
empty=$( { strip_comments "$ZH"; strip_comments "$EN"; } | grep -nE "'[a-zA-Z0-9_.]+': *''" || true)
if [ -n "$empty" ]; then
  echo "❌ 有空文案："
  echo "$empty" | sed "s/^/    /"
  exit 1
fi

echo "✅ 两份语言资源一致"
