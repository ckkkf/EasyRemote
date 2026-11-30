#!/usr/bin/env bash
# legacy 边界检查（P12-T1）。
#
# 规则：**产品路径上的 crate 不得依赖 legacy crate**。
# 产品 crate：er-core / er-proto / er-crypto / er-server / er-data / er-client-api /
#            er-stream / er-mesh / er-sunshine / er-pairing / er-files / er-clipboard /
#            er-input / er-control-client
# legacy crate：er-net / er-agent / er-media
#
# 为什么用脚本而不是 --features legacy：feature 默认关掉的话代码还在、依赖图还在，
# 谁都能再写一句 er_agent::...；依赖检查是**可执行的边界**，新耦合立刻红。
set -uo pipefail

cd "$(dirname "$0")/.."

PRODUCT=(
  er-core er-proto er-crypto er-server er-data er-client-api er-stream er-mesh
  er-sunshine er-pairing er-files er-clipboard er-input er-control-client
)
LEGACY=(er-net er-agent er-media)

fail=0
for crate in "${PRODUCT[@]}"; do
  manifest="crates/$crate/Cargo.toml"
  [ -f "$manifest" ] || continue
  for legacy in "${LEGACY[@]}"; do
    if grep -qE "^$legacy *= *\\{" "$manifest"; then
      echo "❌ $crate 依赖了 legacy crate $legacy（$manifest）"
      fail=1
    fi
  done
done

if [ "$fail" -ne 0 ]; then
  echo
  echo "修法：把要用的东西抽到非 legacy crate（参考 er-control-client 的抽法），"
  echo "或者接受它属于 legacy 路径、把调用方也标成 legacy。"
  exit 1
fi

echo "✅ legacy 边界完好：${#PRODUCT[@]} 个产品 crate 都不依赖 ${LEGACY[*]}"
