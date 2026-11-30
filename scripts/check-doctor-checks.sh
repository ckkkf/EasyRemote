#!/usr/bin/env bash
# `er-cli doctor` 的检查项 ↔ `docs/operations/doctor.md` 的表格（2026-11-30）。
#
# 为什么需要：文档里那张表是手写的，代码里 `Check::new("名字", …)` 也是手写的。
# 加了一个检查项忘了写文档，用户就不知道那一行输出是什么意思；反过来文档写了代码没有，
# 用户会以为自检覆盖了它。两边都不会让任何测试红。
set -uo pipefail

cd "$(dirname "$0")/.."

python3 - <<'PY'
import pathlib, re, sys

code_names = set()
for path in sorted(pathlib.Path('crates/er-cli/src').rglob('*.rs')):
    text = path.read_text(encoding='utf-8', errors='ignore')
    cut = text.find('#[cfg(test)]')
    if cut >= 0:
        text = text[:cut]
    code_names.update(re.findall(r'Check::new\(\s*"([a-z0-9_]+)"', text))
    code_names.update(re.findall(r'name:\s*"([a-z0-9_]+)"\.into\(\)', text))

doc = pathlib.Path('docs/operations/doctor.md').read_text(encoding='utf-8')
doc_names = set()
for line in doc.split('\n'):
    m = re.match(r'^\|\s*`([a-z0-9_]+)`\s*\|', line)
    # 表头那行写的是字段名（`name`），不是检查项。
    if m and m.group(1) != 'name':
        doc_names.add(m.group(1))

print(f'代码 {len(code_names)} 个检查项，文档列出 {len(doc_names)} 个')

missing_in_doc = sorted(code_names - doc_names)
missing_in_code = sorted(doc_names - code_names)
failed = False
if missing_in_doc:
    print('❌ 代码有、文档没写：')
    for name in missing_in_doc:
        print(f'    {name}')
    failed = True
if missing_in_code:
    print('❌ 文档写了、代码没有：')
    for name in missing_in_code:
        print(f'    {name}')
    failed = True
if failed:
    print('')
    print('    修法：代码里加 Check::new，文档里加一行到那张表。')
    sys.exit(1)

print('✅ doctor 检查项与文档一致')
PY
