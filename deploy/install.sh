#!/usr/bin/env bash
# EasyRemote installer: copies binaries and configuration templates.
#
# What it does:      copy 4 executables into --bindir, write config templates
#                    into --configdir (mode 0600, never overwriting an existing
#                    config), install the LaunchAgent plist on macOS, print the
#                    remaining manual steps.
# What it does NOT:  build, sign, notarize, or grant TCC permissions.
#                    There is no code-signing identity in this repository. Every
#                    step in docs/operations/deployment.md "签名与公证" is still
#                    manual and currently UNPERFORMED.
#
# Usage:
#   ./deploy/install.sh [--from DIR] [--bindir DIR] [--configdir DIR]
#                       [--prefix DIR] [--no-launchagent] [--dry-run]
#
# Defaults: --from target/debug, --prefix "$HOME/.local",
#           --bindir "$PREFIX/bin", --configdir "$HOME/.config/easyremote"
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
from_dir="$repo_root/target/debug"
prefix="$HOME/.local"
bindir=""
configdir=""
install_launchagent=1
dry_run=0
binaries="er-hostd er-control er-cli er-server"

usage() {
  sed -n '2,22p' "$0" | sed 's/^# \{0,1\}//'
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --from) from_dir="$2"; shift 2 ;;
    --bindir) bindir="$2"; shift 2 ;;
    --configdir) configdir="$2"; shift 2 ;;
    --prefix) prefix="$2"; shift 2 ;;
    --no-launchagent) install_launchagent=0; shift ;;
    --dry-run) dry_run=1; shift ;;
    --help|-h) usage; exit 0 ;;
    *) echo "install.sh: unknown argument $1" >&2; usage >&2; exit 2 ;;
  esac
done

[ -n "$bindir" ] || bindir="$prefix/bin"
# A relocated prefix must not drop credentials into the caller's real home.
[ -n "$configdir" ] || {
  if [ "$prefix" = "$HOME/.local" ]; then
    configdir="$HOME/.config/easyremote"
  else
    configdir="$prefix/etc/easyremote"
  fi
}

run() {
  if [ "$dry_run" -eq 1 ]; then
    echo "[dry-run] $*"
  else
    "$@"
  fi
}

echo "EasyRemote install"
echo "  binaries : $from_dir -> $bindir"
echo "  configs  : $configdir (mode 0600)"
[ "$dry_run" -eq 1 ] && echo "  (dry run: nothing is written)"

missing=0
for name in $binaries; do
  if [ ! -x "$from_dir/$name" ]; then
    echo "MISSING: $from_dir/$name (build it first: cargo build -p er-hostd -p er-control -p er-cli -p er-server)" >&2
    missing=1
  fi
done
if [ "$missing" -ne 0 ]; then
  exit 3
fi

run mkdir -p "$bindir" "$configdir"
for name in $binaries; do
  # install(1) keeps the mode bits; there is no codesign step and no xattr
  # rewriting, so the copy stays byte-identical to what cargo produced.
  run install -m 0755 "$from_dir/$name" "$bindir/$name"
  if [ "$dry_run" -eq 0 ]; then
    echo "  installed $bindir/$name sha256=$(shasum -a 256 "$bindir/$name" | cut -d' ' -f1)"
  fi
done

write_config() {
  path="$1"
  body="$2"
  if [ -e "$path" ]; then
    echo "  kept existing $path (not overwritten)"
    return
  fi
  if [ "$dry_run" -eq 1 ]; then
    echo "[dry-run] write $path (0600)"
    return
  fi
  # 0600 from the first byte: the file holds the account password used to
  # obtain access tokens.
  ( umask 077; printf '%s\n' "$body" > "$path" )
  echo "  wrote $path (0600)"
}

# The host template comes from the binary itself so it cannot drift from the
# real configuration schema (NodeConfig::default()).
if hostd_template="$("$from_dir/er-hostd" --print-config 2>/dev/null)"; then
  write_config "$configdir/hostd.json" "$hostd_template"
else
  echo "WARN: $from_dir/er-hostd --print-config failed; no host template written" >&2
fi

control_template='{
  "server_url": "http://127.0.0.1:8787",
  "email": "owner@example.com",
  "password": "CHANGE-ME",
  "device_name": "controller-1",
  "session_secs": 30,
  "approve_timeout_secs": 120
}'
write_config "$configdir/control.json" "$control_template"

server_template="$repo_root/deploy/server.example.json"
if [ -f "$server_template" ]; then
  if [ -e "$configdir/server.json" ]; then
    echo "  kept existing $configdir/server.json (not overwritten)"
  elif [ "$dry_run" -eq 1 ]; then
    echo "[dry-run] copy $server_template -> $configdir/server.json (0600)"
  else
    ( umask 077; cp "$server_template" "$configdir/server.json" )
    echo "  wrote $configdir/server.json (0600) - replace the dev secrets before use"
  fi
fi

if [ "$(uname -s)" = "Darwin" ] && [ "$install_launchagent" -eq 1 ]; then
  agents_dir="$HOME/Library/LaunchAgents"
  plist_src="$repo_root/deploy/launchd/com.easyremote.hostd.plist"
  plist_dst="$agents_dir/com.easyremote.hostd.plist"
  run mkdir -p "$agents_dir" "$HOME/Library/Logs/easyremote"
  if [ -e "$plist_dst" ]; then
    echo "  kept existing $plist_dst (not overwritten)"
  elif [ "$dry_run" -eq 1 ]; then
    echo "[dry-run] render $plist_src -> $plist_dst"
  else
    sed -e "s|__BINDIR__|$bindir|g" -e "s|__CONFIGDIR__|$configdir|g" "$plist_src" > "$plist_dst"
    echo "  wrote $plist_dst"
  fi
  echo
  echo "LaunchAgent is installed but NOT started. After editing $configdir/hostd.json:"
  echo "  launchctl bootout gui/\$(id -u)/com.easyremote.hostd 2>/dev/null || true"
  echo "  launchctl bootstrap gui/\$(id -u) $plist_dst"
fi

cat <<EOF

Next steps (all manual; this script performs none of them):
  1. Edit $configdir/hostd.json: server_url, email, password, device_name, receive_dir.
  2. Check the machine:  $bindir/er-cli doctor --json
  3. Grant macOS permissions to the program that starts er-hostd:
       System Settings > Privacy & Security > Screen Recording
       System Settings > Privacy & Security > Accessibility
     Restart that program afterwards; TCC does not apply retroactively.
  4. Start it:
       systemctl --user enable --now easyremote-host.service            (Linux)
       launchctl bootstrap gui/\$(id -u) ~/Library/LaunchAgents/com.easyremote.hostd.plist (macOS)
  5. Signing/notarization: NOT performed. See docs/operations/deployment.md.
EOF
