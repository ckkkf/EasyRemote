#!/usr/bin/env bash
# 路由表一致性：代码里注册的每个端点，文档里必须能找到。
#
# 为什么需要：routes/mod.rs 是唯一事实，docs/architecture/server-architecture.md 的
# 路由表是人手抄的——抄漏了不会报错，只是后来的人按文档对接时才发现少了一堆端点。
# AGENTS R4.3 也要求「新增接口必须在路由表里可见」，这条把它变成可执行的。
#
# 只检查「代码有 → 文档有」这一个方向。
#
# **反向（文档有 → 代码有）不做自动化**：文档里有些路径是简写或历史叙述，
# 例如「关掉则 `/relay` 返回 ER-3004」（实际路由是 /api/v1/sessions/:id/relay）、
# 「所有路径以 `/api/v1` 开头」这种前缀说明——一律会被误判成「文档有代码没有」。
# 2026-11-30 人工核过一遍反向：文档 56 个路径里只有 /metrics、/relay、/api/v1 三个
# 不在正向集合里，三个都解释得通（/metrics 在代码里确实注册了，只是没有 /api/v1 前缀）。
set -uo pipefail

cd "$(dirname "$0")/.."

cd "$(dirname "$0")/.."

ROUTES_RS=crates/er-server/src/routes/mod.rs
DOC=docs/architecture/server-architecture.md

for f in "$ROUTES_RS" "$DOC"; do
  if [ ! -f "$f" ]; then echo "缺少 $f" >&2; exit 1; fi
done

# 文档里的 §4 表用**相对路径**（表头写着「所有路径以 /api/v1 开头」），
# 所以两种写法都认：完整路径，或去掉 /api/v1 前缀的相对路径。
python3 - <<'PY'
import pathlib, re, sys

routes = pathlib.Path('crates/er-server/src/routes/mod.rs').read_text(encoding='utf-8')
doc = pathlib.Path('docs/architecture/server-architecture.md').read_text(encoding='utf-8')

def route_pairs(text):
    """从 .route("PATH", get(a).post(b)) 里抠出 (方法, 路径) 对。

    不能只正则匹配一行：.route( 后面可能换行，链式方法也可能换行。
    所以按括号配对扫描。
    """
    pairs = set()
    for match in re.finditer(r'\.route\(', text):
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
        body = text[start:end + 1]
        path_match = re.search(r'"([^"]+)"', body)
        if not path_match:
            continue
        path = path_match.group(1)
        for method in ('get', 'post', 'put', 'patch', 'delete'):
            if re.search(rf'\b{method}\(', body):
                pairs.add((method.upper(), path))
    return pairs

code_pairs = route_pairs(routes)

# 文档里 §4 表用相对路径（表头写着「所有路径以 /api/v1 开头」），两种写法都认。
doc_pairs = set()
for line in doc.split('\n'):
    # 文档有两张表：一张是「序号 | 方法 | 路径 | ...」，一张是「方法 | 路径 | ...」。
    m = re.match(r'^\|\s*(?:\d+\s*\|\s*)?(GET|POST|PUT|PATCH|DELETE)\s*\|\s*`([^`]+)`', line)
    if not m:
        continue
    method, path = m.group(1), m.group(2)
    doc_pairs.add((method, path))
    doc_pairs.add((method, '/api/v1' + path))

missing = sorted(p for p in code_pairs if p not in doc_pairs)
print(f'代码里 {len(code_pairs)} 个（方法, 路径）对，文档缺失 {len(missing)} 个')
if missing:
    for method, path in missing:
        print(f'  MISSING: {method} {path}')
    print('把上面这些补进 docs/architecture/server-architecture.md 的路由表')
    sys.exit(1)

print('✅ 路由表与代码一致（方法 + 路径逐对核对）')
PY
