#!/usr/bin/env bash
# Verify that er-media's macOS capture backend really captures the screen.
#
# The integration test it runs is #[ignore]d because CI has no desktop and no
# Screen Recording permission. This script makes the human/CI step explicit:
#   1. checks the OS Screen Recording permission (TCC preflight);
#   2. lists the AVFoundation screen devices ffmpeg can see;
#   3. runs the 3-second capture test, which counts frames and measures frame
#      content entropy plus the dominant-color ratio so a blank/solid frame
#      cannot pass as a real capture.
#
# Exit codes: 0 verified, 2 permission missing, 3 capture permission error,
# other non-zero: test/tooling failure.
set -uo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root" || exit 1
log="target/verify_real_capture.log"
mkdir -p target

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "FAIL: real screen capture in er-media is macOS-only (uname=$(uname -s))." >&2
  exit 1
fi
if ! command -v ffmpeg >/dev/null 2>&1; then
  echo "FAIL: ffmpeg is not on PATH; er-media capture spawns it directly." >&2
  exit 1
fi
echo "[1/4] ffmpeg: $(ffmpeg -version 2>/dev/null | head -1)"

permission="unknown"
if command -v swift >/dev/null 2>&1; then
  permission="$(swift -e 'import CoreGraphics; print(CGPreflightScreenCaptureAccess())' 2>/dev/null | tail -1)"
fi
echo "[2/4] Screen Recording permission (CGPreflightScreenCaptureAccess): ${permission:-unknown}"
if [[ "$permission" == "false" ]]; then
  echo "The OS reports that this terminal app has no Screen Recording permission." >&2
  echo "Grant it in System Settings > Privacy & Security > Screen Recording, restart the" >&2
  echo "terminal, then re-run this script. (ffmpeg would otherwise record a blank stream.)" >&2
  exit 2
fi
if [[ "$permission" != "true" ]]; then
  echo "WARN: TCC preflight unavailable; relying on ffmpeg's error classification." >&2
fi

echo "[3/4] AVFoundation screen devices visible to ffmpeg:"
ffmpeg -f avfoundation -list_devices true -i '' 2>&1 | grep -E 'AVFoundation video devices|Capture screen' || true

echo "[4/4] running the ignored 3-second capture test..."
cargo test -p er-media --test real_capture -- --ignored --nocapture --test-threads=1 2>&1 | tee "$log"
status=${PIPESTATUS[0]}

if [[ $status -ne 0 ]]; then
  if grep -Eq 'ER-5001|MediaCapturePermission|not authorized|permission denied|Screen Recording' "$log"; then
    echo "RESULT: capture blocked by the OS permission (see $log)" >&2
    exit 3
  fi
  echo "RESULT: capture verification failed (see $log)" >&2
  exit "$status"
fi

echo "RESULT: real capture verified; frame and entropy statistics are above and in $log"
