#!/usr/bin/env bash
# 检查每个源文件是否真的被编译（2026-11-30）。
#
# 两类：
#   1. `X/tests.rs` 必须在父模块里有 `mod tests;`
#   2. `src/**/*.rs` 必须在**本 crate 的某个文件**里被 `mod <名字>;` 声明
#
# 第二类抓到过：`er-agent/src/control.rs`（35 KB）在控制面客户端迁到
# `er-control-client` 之后没删，`lib.rs` 里也没有 `mod control;`——
# 它从来没被编译，但看起来像是「当前实现」。
#
# 背景：`crates/er-data/src/files/tests.rs` 有 9 个用例，但 `files.rs` 里只有
# 一个内联 `mod tests {}`，**没有 `mod tests;`**——那 9 个用例从来没被编译过。
# Rust 不会对「没被 mod 引用的 .rs 文件」报任何错，所以这类问题只能靠扫。
#
# 判定：对每个 `X/tests.rs`，看它的父模块是否声明了 `mod tests;`：
#   - X 是 src 目录 → 父模块是 lib.rs 或 main.rs
#   - 否则 → 父模块是 X.rs 或 X/mod.rs
set -uo pipefail

fail=0

cd "$(dirname "$0")/.."

python3 - <<'PY'
import pathlib, re, sys

DECL = re.compile(r'mod\s+tests\s*;')


def strip_comments(text):
    """去掉 // 行注释与 /* */ 块注释。

    **为什么必须剥**：以前直接在原文里找 `mod tests;`，把注释掉的
    `// mod tests;` 也算成「已声明」——闸门被一行注释骗过去了（2026-11-30 实测）。
    """
    text = re.sub(r'/\*.*?\*/', '', text, flags=re.DOTALL)
    return re.sub(r'//[^\n]*', '', text)

dead = []
checked = 0
for tests_file in sorted(pathlib.Path('crates').rglob('tests.rs')):
    parent_dir = tests_file.parent
    checked += 1
    candidates = []
    if parent_dir.name == 'src':
        candidates = [parent_dir / 'lib.rs', parent_dir / 'main.rs']
    else:
        candidates = [parent_dir.with_suffix('.rs'), parent_dir / 'mod.rs']

    declared = False
    for cand in candidates:
        if not cand.exists():
            continue
        text = strip_comments(cand.read_text(encoding='utf-8', errors='ignore'))
        if DECL.search(text):
            declared = True
            break

    if not declared:
        wanted = ' 或 '.join(str(c) for c in candidates)
        dead.append((str(tests_file), wanted))

if dead:
    print(f'❌ 这些 tests.rs 没有被编译（父模块里缺少 `mod tests;`）：')
    for path, wanted in dead:
        print(f'  {path}')
        print(f'    期望在 {wanted} 里声明 `mod tests;`')
    sys.exit(1)

print(f'✅ {checked} 个 tests.rs 都被编译')
PY
[ $? -ne 0 ] && fail=1

python3 - <<'PY2'
import pathlib, re, sys

DECL = re.compile(r'mod\s+([a-z_][a-z0-9_]*)\s*;')


def strip_comments(text):
    # 与上面那段同一份逻辑：注释里的 mod 不算声明。
    text = re.sub(r'/\*.*?\*/', '', text, flags=re.DOTALL)
    return re.sub(r'//[^\n]*', '', text)

dead = []
checked = 0
for crate_dir in sorted(pathlib.Path('crates').iterdir()):
    src = crate_dir / 'src'
    if not src.is_dir():
        continue
    files = sorted(src.rglob('*.rs'))
    # 收集本 crate 里所有 `mod xxx;` 声明
    declared = set()
    for f in files:
        declared.update(DECL.findall(strip_comments(f.read_text(encoding='utf-8', errors='ignore'))))
    for f in files:
        rel = f.relative_to(src)
        stem = f.stem
        # 入口文件与 mod.rs 由 rustc 自己找，不需要被声明
        if stem in ('lib', 'main', 'mod'):
            continue
        # src/bin/ 与 src/examples/ 是 cargo 自动发现的独立目标，不走 mod 声明
        if 'bin' in rel.parts or 'examples' in rel.parts:
            continue
        # `foo/bar.rs` 需要被声明为 `mod bar;`（在 foo.rs 或 foo/mod.rs 里）
        checked += 1
        if stem not in declared:
            dead.append((str(f), stem))

if dead:
    print(f'❌ 这些源文件没有被任何 `mod` 声明（不会被编译）：')
    for path, stem in dead:
        print(f'  {path}')
        print(f'    没有任何文件声明 `mod {stem};`')
    sys.exit(1)

print(f'✅ {checked} 个源文件都已被 mod 声明')
PY2
[ $? -ne 0 ] && fail=1

exit "$fail"
