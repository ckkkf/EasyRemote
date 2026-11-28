#!/bin/sh
# Build a distributable EasyRemote.dmg.
#
# The image contains the app, an Applications shortcut and a short install note
# (including what to do when the app is unsigned, which is the case today).
#
# Usage: ./scripts/make_dmg.sh [output-dir]
set -eu

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/.." && pwd)
out="${1:-$repo/dist}"
version=$(sed -n "s/.*CFBundleShortVersionString<\/key><string>\(.*\)<\/string>.*/\1/p" \
  "$repo/apps/desktop/build.sh" | head -1)
version="${version:-0.1.0}"

echo "==> building the app bundle"
"$repo/apps/desktop/build.sh" >/dev/null
app="$repo/apps/desktop/dist/EasyRemote.app"
if [ ! -d "$app" ]; then echo "app bundle missing: $app" >&2; exit 1; fi

staging=$(mktemp -d "${TMPDIR:-/tmp}/er-dmg.XXXXXX")
trap 'rm -rf "$staging"' EXIT
cp -R "$app" "$staging/EasyRemote.app"
ln -s /Applications "$staging/Applications"

cat > "$staging/安装说明.txt" <<'NOTE'
EasyRemote 安装说明
==================

1. 把 EasyRemote.app 拖到 Applications 文件夹。
2. 第一次打开时，macOS 可能提示“无法验证开发者”（当前版本未签名）。
   解决办法：在 Finder 里右键点击 EasyRemote → 打开 → 再点“打开”。
   或者在终端执行：
       xattr -dr com.apple.quarantine /Applications/EasyRemote.app

3. 首次启动会弹出“权限检查”窗口：
   - 屏幕录制：被控端需要（看不到画面就是缺这个）
   - 辅助功能：被控端需要（不能操作鼠标键盘就是缺这个）
   点“打开设置”会直接跳到对应的系统设置面板，打开开关后回到窗口即可看到 ✅。
   注意：授权是按应用授予的，重新安装/替换 .app 后可能需要重新授权。

4. 菜单栏的 ○ 图标可以启动/停止主机服务；第一次启动会询问 EasyRemote 账号。

5. 默认连接本机控制面 http://127.0.0.1:8787。
   要连别的服务器：菜单 → 设置服务器地址…（⌘,）

未签名的版本仅适合内部试用；正式分发需要开发者证书并完成公证。
NOTE

mkdir -p "$out"
dmg="$out/EasyRemote-$version.dmg"
rm -f "$dmg"
echo "==> creating $dmg"
hdiutil create -volname "EasyRemote $version" -srcfolder "$staging" -ov -format UDZO "$dmg" >/dev/null
echo "==> done"
ls -lh "$dmg"
