#!/bin/sh
# Build EasyRemote.apk without Gradle.
#
# The app is a single Activity around a WebView, so the whole pipeline is
# aapt2 -> javac -> d8 -> zipalign -> apksigner. That keeps the build
# reproducible with nothing but the Android SDK and a JDK, and it runs in a
# couple of seconds.
#
# Usage: ./build.sh [output-dir]
set -eu

here=$(cd "$(dirname "$0")" && pwd)
sdk="${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}"
build_tools="${BUILD_TOOLS:-$sdk/build-tools/35.0.0}"
platform="${ANDROID_PLATFORM:-$sdk/platforms/android-35/android.jar}"
out="${1:-$here/dist}"

for tool in aapt2 d8 zipalign apksigner; do
  if [ ! -x "$build_tools/$tool" ]; then
    echo "missing $tool in $build_tools" >&2
    exit 1
  fi
done
if [ ! -f "$platform" ]; then echo "missing android.jar: $platform" >&2; exit 1; fi

work="$here/build"
rm -rf "$work"
mkdir -p "$work/compiled" "$work/classes" "$work/dex" "$out"

echo "==> aapt2 compile"
"$build_tools/aapt2" compile --dir "$here/res" -o "$work/compiled"

echo "==> aapt2 link"
"$build_tools/aapt2" link \
  -o "$work/app-unsigned.apk" \
  -I "$platform" \
  --manifest "$here/AndroidManifest.xml" \
  --min-sdk-version 26 \
  --target-sdk-version 35 \
  --version-code 1 --version-name 0.1.0 \
  --java "$work/gen" \
  "$work/compiled"/*.flat

echo "==> javac"
mkdir -p "$work/gen"
javac --release 17 -nowarn \
  -classpath "$platform" \
  -d "$work/classes" \
  $(find "$here/src" "$work/gen" -name "*.java")

echo "==> d8"
"$build_tools/d8" --min-api 26 --output "$work/dex" \
  $(find "$work/classes" -name "*.class")

echo "==> package"
cp "$work/app-unsigned.apk" "$work/app-with-dex.apk"
(cd "$work/dex" && zip -q -X "$work/app-with-dex.apk" classes.dex)

echo "==> align and sign"
"$build_tools/zipalign" -f -p 4 "$work/app-with-dex.apk" "$work/app-aligned.apk"
keystore="$here/debug.keystore"
if [ ! -f "$keystore" ]; then
  echo "    creating a debug keystore"
  keytool -genkeypair -v -keystore "$keystore" -storepass android -keypass android \
    -alias easyremote -keyalg RSA -keysize 2048 -validity 10000 \
    -dname "CN=EasyRemote Debug,O=EasyRemote,C=CN" >/dev/null 2>&1
fi
"$build_tools/apksigner" sign --ks "$keystore" --ks-pass pass:android \
  --key-pass pass:android --ks-key-alias easyremote \
  --out "$out/EasyRemote.apk" "$work/app-aligned.apk"

echo "==> built $out/EasyRemote.apk"
ls -lh "$out/EasyRemote.apk"
