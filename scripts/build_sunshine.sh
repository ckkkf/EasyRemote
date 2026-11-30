#!/usr/bin/env bash
# 从 third_party/Sunshine 源码构建被控端（P6-T1）。
#
# 产物：build/sunshine/sunshine（macOS 还会打成 Sunshine.app）。
# 我们不使用系统里已安装的 Sunshine：版本、补丁、配置都必须由本仓库控制（G25）。
#
# 用法：
#   ./scripts/build_sunshine.sh [--clean]
#
# 依赖：cmake >= 3.25、C++23 编译器、平台 SDK（macOS: Xcode CLT；Windows: VS 2022）。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SRC="$ROOT/third_party/Sunshine"
BUILD="$ROOT/build/sunshine"

if [ ! -d "$SRC" ]; then
  echo "third_party/Sunshine 不存在：先初始化子模块" >&2
  exit 1
fi

if ! command -v cmake >/dev/null 2>&1; then
  echo "缺少 cmake（>= 3.25）" >&2
  exit 1
fi

if [ "${1:-}" = "--clean" ]; then
  rm -rf "$BUILD"
fi

mkdir -p "$BUILD"
cmake -S "$SRC" -B "$BUILD" \
  -DCMAKE_BUILD_TYPE=Release \
  -DSUNSHINE_ENABLE_TRAY=OFF \
  -DSUNSHINE_ENABLE_CUDA=OFF \
  -DSUNSHINE_PUBLISHER_NAME=EasyRemote

cmake --build "$BUILD" --config Release --parallel "$(nproc 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo 4)"

# 统一产物路径：bundled_binary() 只认这里（P6-T2）。
BIN="$(find "$BUILD" -maxdepth 4 -type f \( -name sunshine -o -name sunshine.exe \) -perm -u+x | head -n1)"
if [ -z "${BIN:-}" ]; then
  echo "构建完成但没找到 sunshine 可执行文件，检查 CMake 输出" >&2
  exit 1
fi
cp -f "$BIN" "$BUILD/$(basename "$BIN")"
echo "OK: $BUILD/$(basename "$BIN")"
