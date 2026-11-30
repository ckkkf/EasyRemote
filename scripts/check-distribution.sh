#!/usr/bin/env bash
# 发版前自检（G21）：把 docs/legal/distribution.md §4 的清单变成可执行检查。
#
# 为什么要有这个脚本：那份清单写在文档里，6 条全是「人记得就查」——
# 和 check-legacy.sh / check_bundled_binaries.sh 以前的状态一样。
# 能自动化的部分自动化，不能的明确标「需要人工」。
#
# 用法：./scripts/check-distribution.sh [--with-binaries <目录>]
#   加 --with-binaries 时额外检查产物动态链接库里没有意外依赖。
set -uo pipefail

cd "$(dirname "$0")/.."

fail=0
manual=0
ok() { echo "  ✅ $1"; }
bad() { echo "  ❌ $1"; fail=1; }
todo() { echo "  ⚠️  $1（需要人工/发版时完成）"; manual=1; }

echo "== 1. 补丁可应用 =="
if [ -d third_party/patches ]; then
  shopt -s nullglob
  patches=(third_party/patches/*.patch)
  shopt -u nullglob
  if [ ${#patches[@]} -eq 0 ]; then
    ok "没有补丁需要检查"
  else
    # 补丁的目标是**上游 Sunshine 的树**（补丁头里写的是 a/src/config.cpp），
    # 所以要带 --directory 指到 vendored 目录，而不是仓库根。
    for p in "${patches[@]}"; do
      if git apply --check --directory=third_party/Sunshine "$p" >/dev/null 2>&1; then
        ok "$p 可应用到 third_party/Sunshine"
      elif git apply --reverse --check --directory=third_party/Sunshine "$p" >/dev/null 2>&1; then
        ok "$p 已经应用在 third_party/Sunshine（反向检查通过）"
      else
        bad "$p 既不能正向也不能反向应用（上游结构变了？）"
      fi
    done
  fi
else
  bad "缺少 third_party/patches/"
fi

echo "== 2. 许可证与清单 =="
for f in LICENSE third_party/VERSIONS.md docs/legal/distribution.md; do
  if [ -s "$f" ]; then ok "$f 存在"; else bad "缺少 $f"; fi
done

echo "== 3. 上游二进制可追溯 =="
if bash scripts/check_bundled_binaries.sh >/tmp/er-dist-bin.log 2>&1; then
  ok "产物里的二进制都能追溯到 third_party 源码"
else
  bad "有无法追溯的二进制（详见 /tmp/er-dist-bin.log）"
fi

echo "== 4. 产物动态链接库 =="
if [ "${1:-}" = "--with-binaries" ]; then
  dir="${2:?--with-binaries 需要目录}"
  if [ ! -d "$dir" ]; then
    bad "目录不存在：$dir"
  elif ! command -v otool >/dev/null 2>&1; then
    todo "otool 不可用，跳过动态库检查"
  else
    # 只允许系统库与 /usr/lib；出现其它路径说明打进了不该打的东西。
    unexpected=0
    while IFS= read -r -d '' bin; do
      while IFS= read -r lib; do
        case "$lib" in
          /usr/lib/*|/System/*|"$bin":|"$dir"/*) ;;
          "") ;;
          *) echo "    UNEXPECTED: $bin -> $lib"; unexpected=$((unexpected + 1)) ;;
        esac
      done < <(otool -L "$bin" 2>/dev/null | tail -n +2 | awk '{print $1}')
    done < <(find "$dir" -type f -perm -u+x -print0 2>/dev/null)
    if [ "$unexpected" -eq 0 ]; then
      ok "产物只链接系统库"
    else
      bad "$unexpected 个意外依赖"
    fi
  fi
else
  todo "没给 --with-binaries，跳过（发版时跑一次）"
fi

echo "== 5. 需要人工确认的条目 =="
todo "发布 tag 与源码包一致（git archive 出的包能编译）"
todo "源码包里含构建说明，别人能照着编出来"
todo "未随包提供源码时，有≥3 年书面要约"

if [ "$fail" -ne 0 ]; then
  echo ""
  echo "❌ 有检查未通过"
  exit 1
fi
echo ""
if [ "$manual" -ne 0 ]; then
  echo "✅ 自动化项全部通过；仍有需要人工确认的条目（见上）"
else
  echo "✅ 全部通过"
fi
