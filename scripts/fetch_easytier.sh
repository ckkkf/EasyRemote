#!/bin/sh
# Fetch the easytier-core sidecar binary for this platform.
#
# EasyRemote ships (or downloads on first run) the EasyTier core so that peers
# can reach each other across NAT without the user configuring anything. This
# script is the packaging step: it puts a verified binary where er-sidecar looks
# for it (next to the executable, or in a bundle/ directory).
#
# Usage:
#   ./scripts/fetch_easytier.sh [output-dir]
#
# Environment:
#   EASYTIER_VERSION   release tag to fetch (default: v2.6.4)
#   EASYTIER_SKIP_DOWNLOAD=1  only look for a local copy, never download
set -eu

version="${EASYTIER_VERSION:-v2.6.4}"
out="${1:-$(cd "$(dirname "$0")/.." && pwd)/bundle/sidecar}"

os=$(uname -s)
arch=$(uname -m)

case "$os" in
  Darwin)
    case "$arch" in
      arm64|aarch64) asset="easytier-macos-aarch64-${version}.zip" ;;
      x86_64)        asset="easytier-macos-x86_64-${version}.zip" ;;
      *) echo "unsupported macOS arch: $arch" >&2; exit 2 ;;
    esac ;;
  Linux)
    case "$arch" in
      aarch64|arm64) asset="easytier-linux-aarch64-${version}.zip" ;;
      x86_64)        asset="easytier-linux-x86_64-${version}.zip" ;;
      *) echo "unsupported Linux arch: $arch" >&2; exit 2 ;;
    esac ;;
  *)
    echo "unsupported platform: $os (Windows: download easytier-windows-x86_64-${version}.zip manually)" >&2
    exit 2 ;;
esac

mkdir -p "$out"
if [ -x "$out/easytier-core" ]; then
  echo "==> already present: $out/easytier-core"
  "$out/easytier-core" --version 2>&1 | head -1 || true
  exit 0
fi

# A machine that already runs the EasyTier GUI has a usable core binary; reuse
# it instead of downloading 30 MB.
local_core=""
for candidate in \
  "/Applications/easytier-gui.app/Contents/MacOS/easytier-core" \
  "/usr/local/bin/easytier-core" \
  "/opt/homebrew/bin/easytier-core" \
  "/usr/bin/easytier-core"; do
  if [ -x "$candidate" ]; then local_core="$candidate"; break; fi
done

if [ -n "$local_core" ]; then
  echo "==> reusing installed core: $local_core"
  cp "$local_core" "$out/easytier-core"
  chmod +x "$out/easytier-core"
  "$out/easytier-core" --version 2>&1 | head -1 || true
  exit 0
fi

if [ "${EASYTIER_SKIP_DOWNLOAD:-0}" = "1" ]; then
  echo "no local core found and downloads are disabled" >&2
  exit 1
fi

url="https://github.com/EasyTier/EasyTier/releases/download/${version}/${asset}"
tmp="${TMPDIR:-/tmp}/easytier-${version}.zip"
echo "==> downloading $asset"
curl -fL --retry 3 --retry-delay 2 -o "$tmp" "$url"
echo "==> extracting easytier-core"
unzip -o -j "$tmp" "*/easytier-core" -d "$out" >/dev/null 2>&1 || unzip -o -j "$tmp" "easytier-core" -d "$out" >/dev/null
chmod +x "$out/easytier-core"
rm -f "$tmp"

echo "==> installed $out/easytier-core"
"$out/easytier-core" --version 2>&1 | head -1 || true
