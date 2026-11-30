#!/usr/bin/env bash
# 全仓自检：Rust + Web + Flutter + 边界 + 进度表。
#
# 为什么要有这个脚本：这些检查以前散在 CI 的四个 job 和若干手工命令里，
# 本地改完代码只跑 `cargo test` 就以为没问题——web 和 flutter 悄悄坏了没人知道。
#
# 用法：
#   ./scripts/verify-all.sh          # 全跑
#   ./scripts/verify-all.sh rust     # 只跑 Rust
#   ./scripts/verify-all.sh web flutter
#
# 需要：cargo、python3、node/npm（apps/web）、flutter（apps/client）。
# 数据库相关测试需要 ER_TEST_DATABASE_URL / ER_TEST_REDIS_URL；
# 没配时 er-server 的集成测试会跳过（它们自己有 skip 逻辑）。
set -uo pipefail

cd "$(dirname "$0")/.."

fail=0
# 每次运行一个独立目录：以前的写法所有检查共用一个 /tmp/er-verify.log，
# 后一个检查会把前一个的失败日志覆盖掉——**失败过但查不到为什么**。
# 现在每个检查一份日志，失败时给出确切路径。
RUN_DIR="/tmp/er-verify-$(date +%Y%m%d-%H%M%S)-$$"
mkdir -p "$RUN_DIR"
LOG_INDEX=0
step() { printf "\n\033[1m== %s ==\033[0m\n" "$1"; }
check() {
  LOG_INDEX=$((LOG_INDEX + 1))
  # 用序号 + 命令首词命名，既能排序也能一眼看出是哪条。
  local slug
  # 用全部参数拼 slug：只取 $1 的话，所有 `bash scripts/check-*.sh` 都会变成
  # 01-bash.log / 02-bash.log，光看文件名分不出是哪一条。
  slug=$(printf "%02d-%s" "$LOG_INDEX" \
    "$(printf "%s " "$@" | sed -E "s#(scripts/)?(check-)?##g" | tr -c "a-zA-Z0-9._-" "_" | cut -c1-60)")
  local log="$RUN_DIR/$slug.log"
  local started
  started=$(date +%s)
  if "$@" >"$log" 2>&1; then
    printf "  ✅ %s (%ss)\n" "$*" "$(( $(date +%s) - started ))"
  else
    printf "  ❌ %s (%ss)\n    日志：%s\n" "$*" "$(( $(date +%s) - started ))" "$log"
    tail -20 "$log" | sed "s/^/    /"
    fail=1
  fi
}

targets=("$@")
[ ${#targets[@]} -eq 0 ] && targets=(rust web flutter boundary)

for target in "${targets[@]}"; do
  case "$target" in
    rust)
      step "Rust"
      check cargo fmt --all -- --check
      check cargo clippy --workspace --all-targets -- -D warnings
      # 跑测试前先看测试 schema 堆了多少：堆到几千个会让迁移失败，
      # 表现为「一堆用例同时红」，看起来像 flaky（2026-11-30 踩过）。
      # 先确认 Postgres/Redis 起着：容器崩过一次，13 个用例报「cannot open database」，
      # 看起来像代码坏了。这条先说是哪一边的问题。
      check bash scripts/check-test-deps.sh
      check bash scripts/guard-test-schemas.sh
      check cargo test --workspace
      ;;
    web)
      step "Web 管理台"
      ( cd apps/web && check npm run typecheck && check npm test && check npm run build )
      ;;
    flutter)
      step "Flutter 客户端"
      # dart format 是 AGENTS 附 C 的要求；以前没有任何地方检查它。
      ( cd apps/client && check dart format --output=none --set-exit-if-changed lib test && check flutter analyze && check flutter test )
      ;;
    boundary)
      step "边界与进度表"
      check bash scripts/check-legacy.sh
      check bash scripts/check_bundled_binaries.sh
      check bash scripts/check-distribution.sh
      check bash scripts/check-error-codes.sh
      check bash scripts/check-routes-doc.sh
      check bash scripts/check-acceptance.sh
      check bash scripts/check-todos.sh
      check bash scripts/check-i18n.sh
      check bash scripts/check-auth-matrix.sh
      check bash scripts/check-test-modules.sh
      check bash scripts/check-doc-structure.sh
      check bash scripts/check-audit-actions.sh
      check bash scripts/check-redis-keys.sh
      check bash scripts/check-doctor-checks.sh
      check python3 scripts/plan_progress.py --check
      ;;
    *)
      echo "未知目标：$target（可选 rust / web / flutter / boundary）"
      exit 2
      ;;
  esac
done

if [ "$fail" -ne 0 ]; then
  echo ""
  echo "❌ 有检查失败（日志都在 $RUN_DIR）"
  exit 1
fi
echo ""
echo "✅ 全部通过（日志：$RUN_DIR）"
