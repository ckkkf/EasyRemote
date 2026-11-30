#!/usr/bin/env bash
# 验收报告完整性：需求 §11 的每一条，报告里都必须有结论与理由。
#
# 为什么需要：docs/reports/acceptance.md 是手写的。手写的报告有两个典型退化：
#   1. 需求加了一条，报告没跟着加 → 少一条结论没人发现；
#   2. 某条从 ✅ 掉回 🟡/⛔ 时，理由被删掉 → 只剩一个图标，看不出为什么。
# 这条脚本把两件事都变成硬检查。
set -uo pipefail

cd "$(dirname "$0")/.."

REQ=docs/product/requirements.md
ACC=docs/reports/acceptance.md

for f in "$REQ" "$ACC"; do
  if [ ! -f "$f" ]; then echo "缺少 $f" >&2; exit 1; fi
done

# 需求 §11 的勾选项数量
req_items=$(sed -n '/^## 11\./,/^## 12\./p' "$REQ" | grep -c '^- \[ \]')
# 报告 §11 表格的数据行（| 数字 | 开头）
acc_rows=$(sed -n '/^## 三、§11/,/^## 四/p' "$ACC" | grep -cE '^\| [0-9]+ \|')

echo "需求 §11：$req_items 条；报告 §11：$acc_rows 条"

fail=0
if [ "$req_items" -ne "$acc_rows" ]; then
  echo "❌ 条数不一致：需求加了/删了条目，报告没跟上"
  fail=1
fi

# 每条结论必须是三个图标之一，且非 ✅ 的行必须有理由（最后一列不能只有图标）。
bad_verdict=$(sed -n '/^## 三、§11/,/^## 四/p' "$ACC" | grep -E '^\| [0-9]+ \|' | grep -vcE '\| (✅|🟡|⛔) \|')
if [ "$bad_verdict" -ne 0 ]; then
  echo "❌ 有 $bad_verdict 行结论不是 ✅/🟡/⛔"
  fail=1
fi

# 非 ✅ 的行，理由列长度必须 > 4 个字符（不能只有「待定」两个字）。
thin=$(sed -n '/^## 三、§11/,/^## 四/p' "$ACC" | grep -E '^\| [0-9]+ \|' | grep -E '\| (🟡|⛔) \|' | awk -F'|' '{gsub(/^ +| +$/, "", $5); if (length($5) <= 4) print $2}')
if [ -n "$thin" ]; then
  echo "❌ 这些行标了 🟡/⛔ 却没写清理由："
  echo "$thin" | sed "s/^/    /"
  fail=1
fi

if [ "$fail" -ne 0 ]; then exit 1; fi
echo "✅ 验收报告完整（条数一致、结论合法、非通过项都有理由）"
