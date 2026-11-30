#!/usr/bin/env bash
# 错误码一致性：客户端文案表里的每个 ER 码，必须在服务端注册表里真实存在。
#
# 为什么需要：Dart 的 _texts 是手写表，Rust 的 number() 也是手写表，两边各写一遍。
# 一旦哪边写错一个数字，用户看到的就是「未知错误（ER-xxxx）」——
# 不崩、不报错，只是文案没了。这类漂移只能靠对表发现。
#
# 检查两个方向，**都判失败**：
#   1. 客户端表里的码 → 必须在服务端注册表里（否则文案永远用不上）；
#   2. 服务端注册表里的码 → 客户端必须有文案。
#
# 第 2 条以前只列出来不判失败，理由是「缺的会落到未知错误兜底」。
# 但那个兜底对用户来说是「未知错误（ER-1234）」——等于没有文案。
# 而这类漂移**不会让任何测试红**，只能靠对表发现，所以必须拦下来。
# （2026-11-30 实测：删掉一条客户端文案，脚本仍打印「✅ 错误码一致」并退出 0。）
set -uo pipefail

cd "$(dirname "$0")/.."

ERRORS_RS=crates/er-core/src/error.rs
ERRORS_DART=apps/client/lib/api/errors.dart

for f in "$ERRORS_RS" "$ERRORS_DART"; do
  if [ ! -f "$f" ]; then echo "缺少 $f" >&2; exit 1; fi
done

# 提取码之前**先剥掉行注释**：注释掉的条目不算数。
# （2026-11-30：把一条文案注释掉，脚本仍认为它在——和 check-test-modules 同一个坑。）
strip_comments() {
  sed 's://.*::' "$1"
}

# 服务端：把 `Xxx => 2001,` 映射成 ER-2001
rust_codes=$(strip_comments "$ERRORS_RS" | grep -oE '=> [0-9]{4}' | sed 's/=> //' | sed 's/^/ER-/' | sort -u)
# 客户端：'ER-1001'
dart_codes=$(strip_comments "$ERRORS_DART" | grep -oE "'ER-[0-9]{4}'" | tr -d "'" | sort -u)

echo "服务端注册表：$(echo "$rust_codes" | wc -l | tr -d ' ') 个码"
echo "客户端文案表：$(echo "$dart_codes" | wc -l | tr -d ' ') 个码"

missing=$(comm -23 <(echo "$dart_codes") <(echo "$rust_codes"))
if [ -n "$missing" ]; then
  echo ""
  echo "❌ 客户端文案表里有服务端不存在的码："
  echo "$missing" | sed "s/^/    /"
  exit 1
fi

unused=$(comm -13 <(echo "$dart_codes") <(echo "$rust_codes"))
if [ -n "$unused" ]; then
  echo ""
  echo "❌ 服务端有、客户端没有文案（用户会看到「未知错误（ER-xxxx）」）："
  echo "$unused" | sed "s/^/    /"
  echo ""
  echo "    修法：在 apps/client/lib/api/errors.dart 的 _texts 里补一条。"
  exit 1
fi

# ── 第三份注册表：Web 控制台 ─────────────────────────────────────────────
# apps/web/src/api/errors.ts 里还有一张「码 → 中文」表（注释写着 mirrored from
# crates/er-core/src/error.rs）。它以前**没有任何闸门**：2026-11-30 查下来
# 它缺 8 个码、还留着 1 个已经从服务端删掉的（9005）。
WEB=apps/web/src/api/errors.ts
if [ -f "$WEB" ]; then
  web_codes=$(strip_comments "$WEB" | grep -oE '"[A-Z_]+", [0-9]{4}' | sed -E 's/.*, //' | sed 's/^/ER-/' | sort -u)
  web_missing=$(comm -13 <(echo "$web_codes") <(echo "$rust_codes"))
  web_extra=$(comm -23 <(echo "$web_codes") <(echo "$rust_codes"))
  if [ -n "$web_missing" ] || [ -n "$web_extra" ]; then
    echo ""
    echo "❌ Web 控制台的错误码表与服务端不一致："
    [ -n "$web_missing" ] && echo "$web_missing" | sed "s/^/    缺 /"
    [ -n "$web_extra" ] && echo "$web_extra" | sed "s/^/    多 /"
    echo ""
    echo "    修法：在 apps/web/src/api/errors.ts 的 ENTRIES 里对齐（多出来的删掉）。"
    exit 1
  fi
  # ── 重试表的两个约束 ────────────────────────────────────────────────
  # 服务端的 retryable 与客户端的「给不给重试按钮」**不是同一张表**，不该相等：
  # 服务端说 4003（已有进行中的会话）值得重试，客户端不该给按钮（白点）。
  # 但有两件事必须成立：
  #   ① 客户端表里的码都得真实存在（防拼错、防服务端删了客户端还留着）；
  #   ② **两张表都必须包含 ER-1005（限流）**——那是最典型「等一等就好」的场景，
  #      客户端明明会解析 retry_after 却不给按钮，就是自相矛盾（2026-11-30 修过）。
  python3 - <<'PY3'
import pathlib, re, sys

RUST = pathlib.Path('crates/er-core/src/error.rs').read_text(encoding='utf-8')
rust_codes = {f'ER-{n}' for n in re.findall(r'=> ([0-9]{4}),', RUST)}

# 只取「重试集合」那一段，不在整个文件里找——文案表里也有 ER-xxxx，会误判。
TARGETS = [
    ('Dart', 'apps/client/lib/api/errors.dart', r'const Set<String> _retryable = \{(.*?)\}'),
    ('Web', 'apps/web/src/api/errors.ts', r'const RETRYABLE = new Set\(\[(.*?)\]\)'),
]

failed = False
for label, path, pattern in TARGETS:
    text = pathlib.Path(path).read_text(encoding='utf-8')
    m = re.search(pattern, text, re.DOTALL)
    if not m:
        print(f'❌ {label}: 找不到重试集合')
        failed = True
        continue
    block = m.group(1)
    codes = set(re.findall(r'ER-([0-9]{4})', block))
    codes |= set(re.findall(r'\b([0-9]{4})\b', block))
    er = {f'ER-{c}' for c in codes}
    unknown = sorted(er - rust_codes)
    if unknown:
        print(f'❌ {label} 的重试表里有服务端不存在的码：{", ".join(unknown)}')
        failed = True
    if 'ER-1005' not in er and '1005' not in codes:
        print(f'❌ {label} 的重试表里没有 1005（限流）——客户端会解析 retry_after 却不给重试按钮')
        failed = True

sys.exit(1 if failed else 0)
PY3
if [ $? -ne 0 ]; then exit 1; fi

  # ── detail 白名单 ↔ 文档 §4.3 ─────────────────────────────────────────
  # `SAFE_DETAIL_PREFIXES` 决定了「detail 里能拿到什么」。文档 §4.3 那张表是手写的，
  # 两边对不上，客户端就会按错误的契约写解析（或者干脆不知道有这个字段）。
  python3 - <<'PY4'
import pathlib, re, sys

code = pathlib.Path('crates/er-server/src/error.rs').read_text(encoding='utf-8')
m = re.search(r'SAFE_DETAIL_PREFIXES: \[&str; \d+\] =\s*\[(.*?)\];', code, re.DOTALL)
if not m:
    print('❌ 找不到 SAFE_DETAIL_PREFIXES')
    sys.exit(1)
prefixes = {p.rstrip('=') for p in re.findall(r'"([a-z_]+=)"', m.group(1))}

doc = pathlib.Path('docs/architecture/server-architecture.md').read_text(encoding='utf-8')
sec = re.search(r'### 4\.3 错误响应体与 `detail` 契约(.*?)(?:\n## |\Z)', doc, re.DOTALL)
if not sec:
    print('❌ 文档里找不到 §4.3')
    sys.exit(1)
documented = set(re.findall(r'`([a-z_]+)=<', sec.group(1)))

missing_in_doc = sorted(prefixes - documented)
missing_in_code = sorted(documented - prefixes)
failed = False
if missing_in_doc:
    print(f'❌ 代码有、文档 §4.3 没写：{", ".join(missing_in_doc)}')
    failed = True
if missing_in_code:
    print(f'❌ 文档 §4.3 写了、代码没有：{", ".join(missing_in_code)}')
    failed = True
sys.exit(1 if failed else 0)
PY4
if [ $? -ne 0 ]; then exit 1; fi

  echo "✅ 错误码一致（服务端 $(echo "$rust_codes" | wc -l | tr -d ' ') 个，Dart $(echo "$dart_codes" | wc -l | tr -d ' ') 个，Web $(echo "$web_codes" | wc -l | tr -d ' ') 个），detail 白名单与 §4.3 一致"
else
  echo "✅ 错误码一致（服务端 $(echo "$rust_codes" | wc -l | tr -d ' ') 个，客户端 $(echo "$dart_codes" | wc -l | tr -d ' ') 个）"
fi
