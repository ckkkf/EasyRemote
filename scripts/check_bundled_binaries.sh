#!/usr/bin/env bash
# 产物来源检查（P6-T10）：确认安装包/构建目录里的二进制都能追溯到 third_party 源码构建。
#
# 用法：./scripts/check_bundled_binaries.sh [目录，默认 build/ 与 dist/]
# 退出码：0 = 全部可追溯；1 = 发现无法追溯的二进制（列出清单）。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ALLOW="$ROOT/third_party/allowed-binaries.txt"
TARGETS=("$@")
if [ ${#TARGETS[@]} -eq 0 ]; then
  TARGETS=("$ROOT/build" "$ROOT/dist")
fi

if [ ! -f "$ALLOW" ]; then
  echo "缺少 $ALLOW（每行一个允许的二进制相对路径，例如 build/sunshine/sunshine）" >&2
  exit 1
fi

unknown=0
for dir in "${TARGETS[@]}"; do
  [ -d "$dir" ] || continue
  while IFS= read -r -d '' file; do
    rel="${file#$ROOT/}"
    if ! grep -qxF "$rel" "$ALLOW"; then
      echo "UNTRACKED: $rel"
      unknown=$((unknown + 1))
    fi
  done < <(find "$dir" -type f \( -name '*.dylib' -o -name '*.so' -o -name '*.dll' -o -name '*.exe' \) -print0 2>/dev/null; \
           find "$dir" -type f -perm -u+x -print0 2>/dev/null)
done

if [ "$unknown" -gt 0 ]; then
  echo "发现 $unknown 个无法追溯的二进制；更新 third_party/allowed-binaries.txt 或改回源码构建" >&2
  exit 1
fi
echo "OK: 所有二进制都可追溯到 third_party 源码构建"
