#!/usr/bin/env bash
# 检查文档的结构性问题：有序列表断号 + 表格单元格超列 + 指向不存在文件的链接（2026-11-30）。
#
# 起因：`deployment.md` 里那张列表是 1、2、3、**5、4**——有人在第 4 条前面插了一条，
# 然后删了旧的第 4 条，编号没重排。读的人会以为漏了一条。
#
# 判定：同一个列表内编号必须 +1 递增；空行/非列表行/换标题都算「换列表」，重置计数。
# 列表项的续行（缩进）不算换列表。
set -uo pipefail

fail=0

cd "$(dirname "$0")/.."

python3 - <<'PY'
import pathlib, re, sys

bad = []
for path in sorted(pathlib.Path('docs').rglob('*.md')):
    lines = path.read_text(encoding='utf-8', errors='ignore').split('\n')
    prev = 0
    for number, line in enumerate(lines, 1):
        match = re.match(r'^(\d+)\.\s', line)
        if match:
            current = int(match.group(1))
            if prev and current != prev + 1:
                bad.append((str(path), number, prev, current))
            prev = current
        elif line.startswith((' ', '\t')):
            continue  # 列表项的续行
        else:
            prev = 0  # 换段/换列表：重置

if bad:
    print('❌ 这些列表的编号断了：')
    for path, number, before, after in bad:
        print(f'  {path}:{number}  {before} -> {after}')
    sys.exit(1)

print('✅ 文档里的有序列表编号连续')
PY
[ $? -ne 0 ] && fail=1

# ── 表格单元格超列 ───────────────────────────────────────────────────────
# 单元格里的裸 `|` 会把一行切成多列，渲染时那一行就散了。
# 转义过的 `\|` 不算（GFM 支持在表格单元格里转义竖线）。
python3 - <<'PY2'
import pathlib, re, sys

def cell_count(line):
    return line.replace('\\|', '').count('|') - 1

bad = []
for path in sorted(pathlib.Path('docs').rglob('*.md')):
    lines = path.read_text(encoding='utf-8', errors='ignore').split('\n')
    i = 0
    while i < len(lines):
        line = lines[i]
        is_header = line.startswith('|') and i + 1 < len(lines) and re.match(r'^\|[\s:|-]+\|\s*$', lines[i + 1])
        if not is_header:
            i += 1
            continue
        header = cell_count(line)
        j = i + 2
        while j < len(lines) and lines[j].startswith('|'):
            if cell_count(lines[j]) > header:
                bad.append((str(path), j + 1, header, cell_count(lines[j])))
            j += 1
        i = j

if bad:
    print('❌ 这些表格行比表头多了列（单元格里有没转义的竖线）：')
    for path, number, header, actual in bad:
        print(f'  {path}:{number}  表头 {header} 列，这一行 {actual} 列')
    print('  修法：把单元格里的 | 写成 \\|')
    sys.exit(1)

print('✅ 表格的列数与表头一致')
PY2
[ $? -ne 0 ] && fail=1

# ── 指向不存在文件的链接 ─────────────────────────────────────────────────
# ADR 改名后忘了改引用，读者点进去 404。
python3 - <<'PY3'
import pathlib, re, sys

bad = []
files = sorted(list(pathlib.Path('docs').rglob('*.md')) + [pathlib.Path('README.md')])
for path in files:
    if not path.exists():
        continue
    text = path.read_text(encoding='utf-8', errors='ignore')
    for match in re.finditer(r'\[([^\]]*)\]\(([^)\s]+)\)', text):
        target = match.group(2).split('#')[0]
        if not target or target.startswith(('http://', 'https://', 'mailto:')):
            continue
        if not (path.parent / target).resolve().exists():
            bad.append((str(path), target))

if bad:
    print('❌ 这些链接指向不存在的文件：')
    for path, target in bad:
        print(f'  {path} -> {target}')
    sys.exit(1)

print('✅ 文档里的相对链接都能解析')
PY3
[ $? -ne 0 ] && fail=1

exit "$fail"
