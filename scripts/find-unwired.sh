#!/usr/bin/env bash
# 找「写了但没人用」的东西（2026-11-30）。四类：
#   1. Rust 公开函数没人调；2. Web 组件没人引用；
#   3. Flutter 页面没被实例化、ErApi 方法没人调；4. 服务端端点没有客户端引用。
#
# 为什么需要：fetchDevicePin 与 verify_update_manifest 都是「实现完整、有用例、
# 但生产代码里零调用」。这种函数比没写的更危险——它让代码看起来完整，
# 也让文档很容易写出「已实现/已接」这种半真话。
#
# 判定方式（保守，只报候选，不判失败）：
#   1. 从产品 crate 的 src 里收集 pub fn name；
#   2. 在全部生产代码（crates/*/src + apps/client/lib + apps/web/src）里数**裸标识符**出现次数；
#   3. 只有定义处那一处 → 报「无调用方」。
#
# 为什么数裸标识符而不是 `name(`：axum 的 handler 是当函数指针传的
# （`post(meta::publish_release)`），用 `name(` 数会把它们全判成「没人调用」——
# 第一版就这么误报了 37 个，加上 handler 之后候选从 77 降到 40。
#
# 已知误报：trait 实现的方法、给外部消费者用的 API、被宏展开调用的。人工过一遍即可。
set -uo pipefail

cd "$(dirname "$0")/.."

python3 - <<'PY'
import re, pathlib, sys

PRODUCT_CRATES = [
    'er-core', 'er-proto', 'er-crypto', 'er-server', 'er-data', 'er-client-api',
    'er-stream', 'er-mesh', 'er-sunshine', 'er-pairing', 'er-files', 'er-clipboard',
    'er-input', 'er-control-client',
    # 产品二进制也算「生产代码」：漏掉它们会让「只在 er-hostd 里被调」的方法
    # 被误判成没人用（report_posture 就这么误报过一次）。
    'er-hostd', 'er-control', 'er-cli',
]

def sources(roots):
    out = []
    for root in roots:
        p = pathlib.Path(root)
        if not p.exists():
            continue
        out.extend(p.rglob('*.rs'))
    return out

prod_files = sources([f'crates/{c}/src' for c in PRODUCT_CRATES] + ['apps/client/lib', 'apps/web/src'])

def strip_tests(text):
    """去掉 #[cfg(test)] 之后的部分。

    测试里调过 ≠ 生产在跑：`ControlClient::data_token` 只在用例里被调，
    以前这样会被算成「有人用」。这个项目的约定是测试写在文件末尾，
    所以从第一个 `#[cfg(test)]` 截断就够了。
    """
    marker = text.find('#[cfg(test)]')
    return text if marker < 0 else text[:marker]

prod_text = {f: strip_tests(f.read_text(encoding='utf-8', errors='ignore')) for f in prod_files}

# **调用方**的统计范围要比「定义方」宽：legacy crate 也是生产代码（legacy 路径在跑）。
# 只在 er-agent 里被调用的 ticket_digest 曾经被误报成「没人用」——
# 因为候选只从产品 crate 里收，而调用方只数了产品 crate。
caller_files = sources([f'crates/{c}/src' for c in PRODUCT_CRATES]
                       + ['crates/er-agent/src', 'crates/er-net/src', 'crates/er-media/src',
                          'crates/er-daemon/src', 'crates/er-clipboard/src',
                          'apps/client/lib', 'apps/web/src'])
caller_text = {f: strip_tests(f.read_text(encoding='utf-8', errors='ignore')) for f in caller_files}

FN_RE = re.compile(r'^\s*pub (?:async )?fn ([a-z_][a-z0-9_]*)', re.MULTILINE)

candidates = []
for crate in PRODUCT_CRATES:
    for f in sources([f'crates/{crate}/src']):
        text = prod_text.get(f)
        if text is None:
            continue
        for name in FN_RE.findall(text):
            # 数**裸标识符**而不是 name(：
            # axum 的 handler 是当函数指针传的（post(meta::publish_release)），
            # 用 name( 数会把它们全判成「没人调用」。
            word = re.compile(rf'\b{re.escape(name)}\b')
            total = sum(len(word.findall(t)) for t in caller_text.values())
            # 定义处本身占 1 次；剩下 0 次才是真的没人用。
            if total <= 1:
                candidates.append((crate, str(f), name))

if not candidates:
    print('✅ 没有发现「只有定义、没有调用」的公开函数')
    sys.exit(0)

print(f'候选 {len(candidates)} 个（人工过一遍：trait 实现 / 外部 API / 宏调用是误报）：')
for crate, path, name in sorted(candidates):
    print(f'  {crate:18} {name:32} {path}')

# ── Web 组件 ───────────────────────────────────────────────────────────
# 只看「定义了但没有任何别处引用」的组件（2026-11-30 查过一遍：0 个）。
web_files = [p for p in pathlib.Path('apps/web/src').rglob('*.ts*')]
unused_web = []
for comp in sorted(pathlib.Path('apps/web/src/components').glob('*.tsx')):
    name = comp.stem
    if name == 'ui':  # 工具集，按需引用其中若干导出
        continue
    pattern = re.compile(rf'\b{re.escape(name)}\b')
    if not any(pattern.search(p.read_text(encoding='utf-8', errors='ignore')) for p in web_files if p != comp):
        unused_web.append(str(comp))

# ── Flutter 页面 ───────────────────────────────────────────────────────
# 找「类定义了但没有任何地方 new 出来」的页面（PermissionsPage 就是这么发现的）。
dart_files = [p for p in pathlib.Path('apps/client/lib').rglob('*.dart')]
unused_pages = []
for page in sorted(pathlib.Path('apps/client/lib/pages').glob('*.dart')):
    text = page.read_text(encoding='utf-8', errors='ignore')
    for cls in re.findall(r'^class ([A-Z][A-Za-z0-9_]*) extends (?:Stateful)?(?:Stateless)?Widget', text, re.MULTILINE):
        ctor = re.compile(rf'\b{re.escape(cls)}\(')
        uses = sum(len(ctor.findall(p.read_text(encoding='utf-8', errors='ignore'))) for p in dart_files if p != page)
        if uses == 0:
            unused_pages.append((cls, str(page)))

# ── Dart API 方法 ───────────────────────────────────────────────────────
# 找「ErApi 里定义了但 lib/ 里没人调」的方法（fetchDevicePin / clientBootstrap 都是这么发现的）。
#
# 正则用 `Future<.*?>` 而不是 `Future<[^>]+>`：返回类型可能是
# `Future<Map<String, dynamic>>`，里面有 '>'，用 [^>]+ 会整类漏掉。
api_file = pathlib.Path('apps/client/lib/api/er_api.dart')
unused_api = []
if api_file.exists():
    api_text = api_file.read_text(encoding='utf-8')
    methods = re.findall(r'^  Future<.*?> ([a-z][A-Za-z0-9_]*)\(', api_text, re.MULTILINE)
    others = [p for p in dart_files if p.name != 'er_api.dart']
    other_text = '\n'.join(p.read_text(encoding='utf-8', errors='ignore') for p in others)
    for name in sorted(set(methods)):
        if not re.search(r'\b' + name + r'\(', other_text):
            unused_api.append(name)

# ── 服务端端点 ─────────────────────────────────────────────────────────
# 找「服务端有路由、但没有任何客户端引用」的端点。
#
# 抓到过：`/sessions/:id/data-token` 与 `/data-secret` **只有测试在调**，
# 也就是说数据面（`er-data`）在实际使用中不可达——服务端 1 GiB 实测通过，
# 但没有任何客户端去取那个 `dt1` 令牌。
#
# 匹配方式：把服务端路径拆成字面量段（丢掉 `:param` 与 api/v1），
# 要求每一段都出现在客户端代码里。客户端会用字符串插值拼路径，
# 所以不能直接比整条路径。
unused_routes = []
routes_file = pathlib.Path('crates/er-server/src/routes/mod.rs')
if routes_file.exists():
    route_text = routes_file.read_text(encoding='utf-8')
    paths = sorted(set(re.findall(r'"(/api/v1/[^"]*)"', route_text)))
    client_text = '\n'.join(
        p.read_text(encoding='utf-8', errors='ignore')
        for root in ['apps/client/lib', 'apps/web/src', 'crates/er-control-client/src',
                     'crates/er-cli/src', 'crates/er-hostd/src']
        for p in pathlib.Path(root).rglob('*')
        if p.suffix in ('.dart', '.ts', '.tsx', '.rs')
    )
    for path in paths:
        segs = [s for s in path.split('/')
                if s and not s.startswith(':') and s not in ('api', 'v1')]
        if not segs:
            continue
        if not all(re.search(r'\b' + re.escape(s) + r'\b', client_text) for s in segs):
            unused_routes.append(path)

print()
if unused_web:
    print(f'Web 组件没人引用（{len(unused_web)} 个）：')
    for path in unused_web:
        print(f'  {path}')
else:
    print('✅ Web 组件都有引用')

if unused_pages:
    print(f'Flutter 页面没被实例化（{len(unused_pages)} 个）：')
    for cls, path in unused_pages:
        print(f'  {cls:24} {path}')
else:
    print('✅ Flutter 页面都有人用')

if unused_api:
    print(f'Dart API 方法没人调（{len(unused_api)} 个）：')
    for name in unused_api:
        print(f'  ErApi.{name}')
else:
    print('✅ ErApi 的方法都在用')

if unused_routes:
    print(f'服务端端点没有客户端引用（{len(unused_routes)} 个）：')
    for path in unused_routes:
        print(f'  {path}')
else:
    print('✅ 所有端点都有客户端在调')
PY
