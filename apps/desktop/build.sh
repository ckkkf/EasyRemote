#!/bin/sh
# Build EasyRemote.app.
#
# Bundles:
#   Contents/MacOS/EasyRemote      the native shell (WKWebView + menu bar)
#   Contents/Resources/bin/er-hostd  host daemon
#   Contents/Resources/bin/er-server control plane (optional, for a local install)
#   Contents/Resources/bin/easytier-core  bundled virtual network (if fetched)
#   Contents/Resources/web/         the built console, served by er-server
#
# Usage: ./build.sh [output-dir] [--debug]
set -eu

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
profile=release
out=""
for arg in "$@"; do
  case "$arg" in
    --debug) profile=debug ;;
    *) out="$arg" ;;
  esac
done
out="${out:-$here/dist}"
app="$out/EasyRemote.app"
bin="$app/Contents/Resources/bin"

echo "==> building rust binaries ($profile)"
if [ "$profile" = "release" ]; then
  (cd "$repo" && cargo build --release -p er-hostd -p er-server)
  src="$repo/target/release"
else
  (cd "$repo" && cargo build -p er-hostd -p er-server)
  src="$repo/target/debug"
fi

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$bin" "$app/Contents/Resources/web"

echo "==> compiling main.swift"
swiftc \
  -swift-version 5 \
  -O \
  -framework Cocoa \
  -framework WebKit \
  "$here/main.swift" \
  -o "$app/Contents/MacOS/EasyRemote"

echo "==> bundling daemons"
cp "$src/er-hostd" "$bin/er-hostd"
cp "$src/er-server" "$bin/er-server"
chmod +x "$bin/er-hostd" "$bin/er-server"

if [ -x "$repo/bundle/sidecar/easytier-core" ]; then
  cp "$repo/bundle/sidecar/easytier-core" "$bin/easytier-core"
  echo "    sidecar: bundled"
else
  echo "    sidecar: MISSING (run scripts/fetch_easytier.sh; the app still works on direct paths)"
fi

if [ -f "$repo/apps/web/dist/index.html" ]; then
  cp -R "$repo/apps/web/dist/." "$app/Contents/Resources/web/"
  echo "    console: bundled"
else
  echo "    console: MISSING (cd apps/web && npm run build)"
fi

cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>EasyRemote</string>
  <key>CFBundleDisplayName</key><string>EasyRemote</string>
  <key>CFBundleIdentifier</key><string>com.easyremote.desktop</string>
  <key>CFBundleVersion</key><string>0.1.0</string>
  <key>CFBundleShortVersionString</key><string>0.1.0</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleExecutable</key><string>EasyRemote</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSPrincipalClass</key><string>NSApplication</string>
  <key>LSUIElement</key><false/>
</dict>
</plist>
PLIST

echo "==> built $app"
du -sh "$app"
