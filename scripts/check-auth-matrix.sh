#!/usr/bin/env bash
# 鉴权矩阵漂移检查（R4.3）：routes/mod.rs 里的每个端点，
# 都必须在 crates/er-server/tests/auth_matrix.rs 的四张表里出现一次。
#
# 为什么需要：那个测试是「新增端点忘了加鉴权」的唯一防线，
# 但它靠手抄路由表——漏抄一个新端点，防线就静默失效。
#
# 比较方式：把两边的路径都切成段，非字面量段（`:id` 或具体 id）统一成 `*`，
# 再按「方法 + 形状」逐对比对。
#
# **注意**：以前的实现只比路径不比方法（注释写着「方法 + 形状」，代码里只有形状）。
# 于是删掉 `("GET", "/api/v1/devices")` 那一行它照样报 54/54——
# 因为 `POST /api/v1/devices` 还在。2026-11-30 实测发现。
set -uo pipefail

cd "$(dirname "$0")/.."

python3 - <<'PY'
import re, sys

ROUTES = 'crates/er-server/src/routes/mod.rs'
MATRIX = 'crates/er-server/tests/auth_matrix.rs'

PATH_RE = re.compile(r'"(/(?:api/v1|admin|internal|metrics)[^"]*)"')

def shape(path):
    segs = []
    for seg in path.strip('/').split('/'):
        if not seg:
            continue
        # 路由模板参数（:id / :code / :action）与具体 id 都归成 *
        if seg.startswith(':') or re.fullmatch(r'[A-Za-z]+_[0-9A-Za-z]+', seg) or seg.isdigit():
            segs.append('*')
        else:
            segs.append(seg)
    return '/'.join(segs)

# 带命名动作段的模板（:action）要展开成它实际接受的值，
# 否则 shape 比对时永远对不上（测试里写的是具体动作名）。
ACTION_EXPANSIONS = {
    '/admin/users/:id/:action': ['/admin/users/:id/ban', '/admin/users/:id/unban'],
}

def code_pairs(text):
    """从 .route("PATH", get(a).post(b)) 抠出 (方法, 路径)。按括号配对扫描，兼容换行。"""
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
                for expanded in ACTION_EXPANSIONS.get(path, [path]):
                    pairs.add((method.upper(), shape(expanded)))
    return pairs

code_set = code_pairs(open(ROUTES, encoding='utf-8').read())

matrix_text = open(MATRIX, encoding='utf-8').read()
# 矩阵里的元组可能跨行（( 换行 "GET", 换行 "/api/v1/…", 换行 ),），所以要允许空白与换行。
matrix_set = {
    (m, shape(p))
    for m, p in re.findall(r'\(\s*"([A-Z]+)"\s*,\s*"([^"]+)"\s*,?\s*\)', matrix_text)
}

missing = sorted(code_set - matrix_set)
print(f'代码里 {len(code_set)} 个（方法, 端点），鉴权矩阵覆盖 {len(matrix_set)} 个')
if missing:
    for method, path in missing:
        print(f'MISSING: {method} /{path} 不在鉴权矩阵里')
    print('把这些补进 auth_matrix.rs 的 PUBLIC / PROTECTED / BODY_AUTH / PROTOCOL_FIRST 之一')
    sys.exit(1)
print('✅ 鉴权矩阵覆盖全部端点')
PY
