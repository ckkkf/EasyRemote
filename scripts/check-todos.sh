#!/usr/bin/env bash
# 裸 TODO 检查（AGENTS R7）：每个 TODO/FIXME 必须带缺口编号或 ADR 编号，且那个编号真实存在。
#
# 为什么需要：裸 TODO 是「以后补」的同义词，而「以后」永远不会来。
# 带编号还不够——编号可能指向一个已经被删掉的缺口，那等于没写。
#
# 认的格式：TODO(G28) / TODO(N5) / TODO(ADR-0011)，FIXME 同理。
# 跳过：node_modules、target、以及**正文里提到** TODO 的行（用反引号包起来的，例如
#       解释「这里以前挂过 TODO(N5)」）。
set -uo pipefail

cd "$(dirname "$0")/.."

GAPS=docs/architecture/known-gaps.md
ADR_DIR=docs/adr

if [ ! -f "$GAPS" ]; then echo "缺少 $GAPS" >&2; exit 1; fi

# 已知编号集合：known-gaps 的 G*/N* + docs/adr 的文件名里的 ADR 号
known=$( {
  grep -oE '^\| (G|N)[0-9]+' "$GAPS" | tr -d '| '
  if [ -d "$ADR_DIR" ]; then
    ls "$ADR_DIR" | grep -oE '^[0-9]{4}' | sed 's/^/ADR-/'
  fi
} | sort -u)

# 扫描范围：只扫自己写的代码，不扫依赖
files=$(find crates apps/client/lib apps/web/src scripts -type f \
  \( -name '*.rs' -o -name '*.dart' -o -name '*.ts' -o -name '*.tsx' -o -name '*.sh' \) \
  2>/dev/null | grep -v node_modules | grep -v '/target/' | grep -v 'check-todos.sh')

bare=0
unknown=0
while IFS= read -r hit; do
  [ -z "$hit" ] && continue
  file=${hit%%:*}
  rest=${hit#*:}
  line=${rest%%:*}
  text=${rest#*:}
  # 正文里提到（反引号包起来）的不算待办
  case "$text" in
    *'`TODO('*'`'*|*'`FIXME('*'`'*) continue ;;
  esac
  id=$(printf "%s" "$text" | grep -oE "(TODO|FIXME)\((G[0-9]+|N[0-9]+|ADR-[0-9]{4})\)" | head -1 | sed -E "s/.*\((.*)\)/\1/")
  if [ -z "$id" ]; then
    echo "BARE: $file:$line  $text"
    bare=$((bare + 1))
    continue
  fi
  if ! printf "%s\n" "$known" | grep -qxF "$id"; then
    echo "UNKNOWN: $file:$line  引用了不存在的编号 $id"
    unknown=$((unknown + 1))
  fi
done < <(grep -rnE "TODO|FIXME" $files 2>/dev/null)

if [ "$bare" -ne 0 ]; then
  echo "❌ 有 $bare 处裸 TODO/FIXME（必须带 G*/N*/ADR 编号）"
  exit 1
fi
if [ "$unknown" -ne 0 ]; then
  echo "❌ 有 $unknown 处引用了不存在的缺口编号"
  exit 1
fi
echo "✅ TODO/FIXME 都带有效编号"
