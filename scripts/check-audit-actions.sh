#!/usr/bin/env bash
# 审计动作一致性（2026-11-30）：代码里的 audit_action 常量 ↔ 文档 §4.2 的清单。
#
# 为什么需要：两边各写一遍。`ws.connect` 曾经只在 `ws.rs` 里写成字符串字面量
# （注册表里没有、文档里却有），`auth.password_change` / `device.policy` 则相反——
# 注册表里有、文档没列。这类漂移不会让任何测试红。
#
# 检查两个方向，都判失败。
set -uo pipefail

cd "$(dirname "$0")/.."

python3 - <<'PY'
import pathlib, re, sys

svc = pathlib.Path('crates/er-server/src/service.rs').read_text(encoding='utf-8')
code = sorted(set(re.findall(r'pub const [A-Z_]+: &str = "([a-z_.]+)"', svc)))

doc = pathlib.Path('docs/architecture/server-architecture.md').read_text(encoding='utf-8')
section = re.search(r'## 4\.2 审计动作清单(.*?)(?:\n## |\Z)', doc, re.DOTALL)
if not section:
    print('❌ 文档里找不到 §4.2 审计动作清单')
    sys.exit(1)
doc_actions = sorted(set(re.findall(r'`([a-z]+\.[a-z_.]+)`', section.group(1))))

print(f'代码 {len(code)} 个审计动作，文档列出 {len(doc_actions)} 个')

missing_in_doc = [a for a in code if a not in doc_actions]
missing_in_code = [a for a in doc_actions if a not in code]
failed = False
if missing_in_doc:
    print('❌ 代码有、文档没列：')
    for action in missing_in_doc:
        print(f'    {action}')
    failed = True
if missing_in_code:
    print('❌ 文档列了、代码没有（可能是写成了字符串字面量）：')
    for action in missing_in_code:
        print(f'    {action}')
    failed = True
if failed:
    print('')
    print('    修法：代码里加到 service::audit_action，文档里加到 §4.2 那一行。')
    sys.exit(1)

print('✅ 审计动作表与代码一致')
PY


# ── 调用点不许绕过注册表 ─────────────────────────────────────────────────
# 光对「注册表 ↔ 文档」不够：代码里可以写 `record_audit(&state, "admin.ban", …)`，
# 注册表和文档都不知道它存在（2026-11-30 在 admin.rs 里抓到四个这样的）。
# 这条把 record_audit 的第二个实参抠出来，要求它来自 `audit_action::`。
python3 - <<'PY2'
import pathlib, re, sys

bad = []
for path in sorted(pathlib.Path('crates/er-server/src').rglob('*.rs')):
    text = path.read_text(encoding='utf-8', errors='ignore')
    # 测试模块里的调用不查（那里会故意造字符串）
    cut = text.find('#[cfg(test)]')
    if cut >= 0:
        text = text[:cut]
    for match in re.finditer(r'record_audit\s*\(', text):
        start = match.end() - 1
        depth = 0
        end = start
        for i in range(start, len(text)):
            if text[i] == '(':
                depth += 1
            elif text[i] == ')':
                depth -= 1
                if depth == 0:
                    end = i
                    break
        body = text[start + 1:end]
        # 按顶层逗号切参数
        args, depth, current = [], 0, ''
        for ch in body:
            if ch in '([{':
                depth += 1
            elif ch in ')]}':
                depth -= 1
            if ch == ',' and depth == 0:
                args.append(current.strip())
                current = ''
            else:
                current += ch
        if current.strip():
            args.append(current.strip())
        if len(args) < 2:
            continue
        action = args[1]
        if action.startswith('"') or action.startswith("'"):
            line = text[:match.start()].count('\n') + 1
            bad.append((str(path), line, action))

if bad:
    print('❌ 这些 record_audit 直接写了字符串，绕过了 audit_action 注册表：')
    for path, line, action in bad:
        print(f'  {path}:{line}  {action}')
    print('')
    print('    修法：在 service::audit_action 里加常量，调用点改成 audit_action::XXX。')
    sys.exit(1)

print('✅ record_audit 的调用点都走注册表')
PY2
