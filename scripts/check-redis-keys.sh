#!/usr/bin/env bash
# Redis 键不许散落（R9）：键前缀必须集中在 `redis_keys.rs`。
#
# 为什么需要：`hub.rs` 以前直接写 `"er:signal:device:*"`——前缀在常量里、
# 通配在别处，改前缀就会漏改这一处，订阅悄悄失效（不报错，只是收不到消息）。
#
# 判定：`crates/er-server/src` 里出现 `"er:` 字面量，且不在 `redis_keys.rs` 里 → 失败。
# 测试代码（`#[cfg(test)]` 之后）与 `er:test:` 前缀不查。
set -uo pipefail

cd "$(dirname "$0")/.."

python3 - <<'PY'
import pathlib, re, sys

bad = []
for path in sorted(pathlib.Path('crates/er-server/src').rglob('*.rs')):
    if path.name == 'redis_keys.rs':
        continue
    text = path.read_text(encoding='utf-8', errors='ignore')
    cut = text.find('#[cfg(test)]')
    if cut >= 0:
        text = text[:cut]
    for number, line in enumerate(text.split('\n'), 1):
        for literal in re.findall(r'"(er:[^"]*)"', line):
            if literal.startswith('er:test:'):
                continue
            bad.append((str(path), number, literal))

if bad:
    print('❌ 这些 Redis 键写在了 redis_keys.rs 之外：')
    for path, number, literal in bad:
        print(f'  {path}:{number}  {literal}')
    print('')
    print('    修法：在 redis_keys.rs 里加常量或构造函数，调用点引用它。')
    sys.exit(1)

print('✅ Redis 键都集中在 redis_keys.rs')
PY
