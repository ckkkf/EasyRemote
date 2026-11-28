#!/bin/sh
# Build EasyRemote.app from main.swift.
#
# The shell is a thin WKWebView window around the web console; it needs no
# bundler and no third-party runtime, only the system SDK.
#
# Usage: ./build.sh [output-dir]
set -eu

here=$(cd "$(dirname "$0")" && pwd)
out="${1:-$here/dist}"
app="$out/EasyRemote.app"

mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"

echo "==> compiling main.swift"
swiftc \
  -swift-version 5 \
  -O \
  -framework Cocoa \
  -framework WebKit \
  "$here/main.swift" \
  -o "$app/Contents/MacOS/EasyRemote"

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
</dict>
</plist>
PLIST

echo "==> built $app"
du -sh "$app"
