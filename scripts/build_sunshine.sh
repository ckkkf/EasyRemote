#!/bin/sh
# Build the vendored Sunshine (host-side capture/encode/stream engine).
#
# Sunshine is compiled from third_party/Sunshine as part of the EasyRemote
# build; we do not ship their prebuilt release.
#
# Requirements on macOS:
#   brew install cmake pkgconf boost nlohmann-json miniupnpc pcre2 opus ffmpeg
#
# Usage: ./scripts/build_sunshine.sh [build-dir]
set -eu

here=$(cd "$(dirname "$0")/.." && pwd)
build="${1:-$here/build/sunshine}"
src="$here/third_party/Sunshine"

if [ ! -d "$src" ]; then
  echo "Sunshine is not vendored; run scripts/vendor_upstreams.sh" >&2
  exit 1
fi

ICU_LIB=$(ls -d /opt/homebrew/opt/icu4c/lib 2>/dev/null || true)

echo "==> configuring"
cmake -S "$src" -B "$build" \
  -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_PREFIX_PATH="/opt/homebrew${ICU_LIB:+;$ICU_LIB/..}" \
  ${ICU_LIB:+-DCMAKE_EXE_LINKER_FLAGS="-L$ICU_LIB"} \
  -DSUNSHINE_ENABLE_TRAY=OFF \
  -DSUNSHINE_ENABLE_TESTS=OFF \
  -DBUILD_TESTING=OFF

echo "==> building"
cmake --build "$build" --config Release -j "$(sysctl -n hw.ncpu 2>/dev/null || echo 4)"

echo "==> built:"
ls -lh "$build/Sunshine.app/Contents/MacOS/Sunshine" 2>/dev/null || ls -lh "$build/sunshine"
