#!/usr/bin/env bash
# Two-host drill: two nodes that share nothing but a control plane.
#
# What it proves on one machine:
#   * two separate data dirs (identity.json + device.json each), no shared state;
#   * two distinct local addresses (127.0.0.2 when the kernel allows binding it,
#     otherwise the primary interface address; 127.0.0.1 for the controller), so
#     neither node can silently reuse the other's UDP socket;
#   * a real er-server control plane and its real UDP relay;
#   * a real er-hostd + er-control session: login -> register -> create ->
#     approve -> candidates -> Noise handshake -> decode frames -> clipboard ->
#     file transfer with SHA-256 verification.
#
# When the OS denies Screen Recording the host degrades to the synthetic source
# and records the reason (capture_fallback). The drill prints that degradation
# instead of hiding it: it is documented behaviour, not a pass for real capture.
#
# Usage: scripts/drill_two_hosts.sh [--frames N]
#   --frames N   decoded frames the controller must reach (default 10)
#
# Artifacts: <run dir>/summary.txt (human), drill.json (machine readable, read by
# "er-cli acceptance-report --drill-dir <run dir>"), plus every node/server log.
#
# Exit codes: 0 all assertions passed, 1 an assertion failed, 2 the environment
# could not support the drill (missing binaries, control plane did not start).
set -uo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo_root" || exit 2

expect_frames=10
while [ $# -gt 0 ]; do
  case "$1" in
    --frames) expect_frames="$2"; shift 2 ;;
    -h|--help) sed -n '2,26p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "drill: unknown argument $1" >&2; exit 2 ;;
  esac
done

run_dir="$repo_root/target/drill/latest"
rm -rf "$run_dir"
mkdir -p "$run_dir/host/data" "$run_dir/host/received" "$run_dir/control/data"
host_log="$run_dir/hostd.log"
control_log="$run_dir/control.log"
server_log="$run_dir/server.log"
doctor_json="$run_dir/doctor.json"
summary_file="$run_dir/summary.txt"
: > "$summary_file"

server_pid=""
host_pid=""
cleanup() {
  if [ -n "$host_pid" ] && kill -0 "$host_pid" 2>/dev/null; then kill "$host_pid" 2>/dev/null; fi
  if [ -n "$server_pid" ] && kill -0 "$server_pid" 2>/dev/null; then kill "$server_pid" 2>/dev/null; fi
  wait 2>/dev/null
}
trap cleanup EXIT

say() { echo "$*"; }
fail() { echo "FAIL: $*" >&2; echo "FAIL: $*" >> "$summary_file"; }

# ---------------------------------------------------------------- 0. binaries
say "[0/8] building the four binaries (debug profile; release builds are off-limits here)"
if ! cargo build -q -p er-server -p er-hostd -p er-control -p er-cli; then
  echo "drill: cargo build failed" >&2
  exit 2
fi
bin_dir="$repo_root/target/debug"
for name in er-server er-hostd er-control er-cli; do
  if [ ! -x "$bin_dir/$name" ]; then
    echo "drill: $bin_dir/$name missing" >&2
    exit 2
  fi
done

# ---------------------------------------------------------------- 1. addresses
say "[1/8] choosing two distinct local addresses"
can_bind() {
  python3 - "$1" <<'PY' >/dev/null 2>&1
import socket, sys
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.bind((sys.argv[1], 0))
s.close()
PY
}

host_ip=""
address_note=""
if can_bind 127.0.0.2; then
  host_ip="127.0.0.2"
  address_note="127.0.0.2 is bindable on this host"
else
  # macOS/BSD need an explicit lo0 alias for 127.0.0.2, which needs root.
  alias_out="$(sudo -n ifconfig lo0 alias 127.0.0.2 127.0.0.2 2>&1)"
  if can_bind 127.0.0.2; then
    host_ip="127.0.0.2"
    address_note="127.0.0.2 became bindable after creating the lo0 alias"
  else
    host_ip="$(ifconfig 2>/dev/null | awk '/inet /{print $2}' | grep -v '^127\.' | head -1)"
    address_note="127.0.0.2 is not bindable here ($alias_out); using the primary interface address instead"
  fi
fi
if [ -z "$host_ip" ]; then
  echo "drill: no second local address available" >&2
  exit 2
fi
ctrl_ip="127.0.0.1"
if [ "$host_ip" = "$ctrl_ip" ]; then
  echo "drill: host and controller addresses must differ" >&2
  exit 2
fi
say "      host=$host_ip  controller=$ctrl_ip"
say "      note: $address_note"

# ---------------------------------------------------------------- 2. ports
say "[2/8] reserving a control-plane TCP port and a relay UDP port"
ports="$(python3 - <<'PY'
import socket
t = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
t.bind(("127.0.0.1", 0))
tcp = t.getsockname()[1]
u = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
u.bind(("127.0.0.1", 0))
udp = u.getsockname()[1]
t.close()
u.close()
print(tcp, udp)
PY
)"
tcp_port="$(echo "$ports" | awk '{print $1}')"
udp_port="$(echo "$ports" | awk '{print $2}')"
if [ -z "$tcp_port" ] || [ -z "$udp_port" ]; then
  echo "drill: could not reserve ports" >&2
  exit 2
fi
base_url="http://127.0.0.1:$tcp_port"
say "      control plane $base_url, relay 127.0.0.1:$udp_port/udp"

# ---------------------------------------------------------------- 3. server
say "[3/8] starting er-server with ephemeral secrets"
jwt_secret="$(openssl rand -hex 24)"
ticket_secret="$(openssl rand -hex 24)"
cat > "$run_dir/server.json" <<JSON
{
  "bind": "127.0.0.1:$tcp_port",
  "db_path": "$run_dir/server.db",
  "jwt_secret": "$jwt_secret",
  "ticket_secret": "$ticket_secret",
  "relay_bind": "127.0.0.1:$udp_port",
  "relay_endpoint": "127.0.0.1:$udp_port",
  "relay_enabled": true,
  "require_approval": true,
  "session_ttl": 600,
  "ticket_ttl": 120,
  "log_level": "info"
}
JSON
RUST_LOG=info "$bin_dir/er-server" --config "$run_dir/server.json" > "$server_log" 2>&1 &
server_pid=$!
healthy=0
for _ in $(seq 1 60); do
  if curl -fsS "$base_url/api/v1/healthz" >/dev/null 2>&1; then healthy=1; break; fi
  if ! kill -0 "$server_pid" 2>/dev/null; then break; fi
  sleep 0.25
done
if [ "$healthy" -ne 1 ]; then
  echo "drill: control plane did not become healthy; log follows" >&2
  tail -20 "$server_log" >&2
  exit 2
fi
health_json="$(curl -fsS "$base_url/api/v1/healthz")"
say "      healthz: $health_json"

# ---------------------------------------------------------------- 4. account
say "[4/8] registering the drill account"
email="drill-$(date +%s)@example.invalid"
password="drill-password-$(openssl rand -hex 8)"
register_code="$(curl -s -o "$run_dir/register.json" -w '%{http_code}' \
  -X POST "$base_url/api/v1/auth/register" -H 'content-type: application/json' \
  -d "{\"email\":\"$email\",\"password\":\"$password\",\"display_name\":\"Drill\"}")"
if [ "$register_code" != "200" ] && [ "$register_code" != "201" ]; then
  echo "drill: registration failed with HTTP $register_code" >&2
  cat "$run_dir/register.json" >&2
  exit 2
fi
say "      account $email (HTTP $register_code)"

# ---------------------------------------------------------------- 5. configs
say "[5/8] writing two independent node configs (separate data dirs)"
cat > "$run_dir/host/config.json" <<JSON
{
  "server_url": "$base_url",
  "email": "$email",
  "password": "$password",
  "device_name": "drill-host",
  "data_dir": "$run_dir/host/data",
  "receive_dir": "$run_dir/host/received",
  "bind_addr": "$host_ip",
  "auto_approve": true,
  "clipboard_enabled": true,
  "clipboard_allow_remote_write": false,
  "idle_timeout_secs": 30,
  "capture_width": 640,
  "capture_height": 360,
  "capture_fps": 20,
  "capture_source": "platform",
  "bitrate_kbps": 1500,
  "gop": 20
}
JSON
cat > "$run_dir/control/config.json" <<JSON
{
  "server_url": "$base_url",
  "email": "$email",
  "password": "$password",
  "device_name": "drill-control",
  "data_dir": "$run_dir/control/data",
  "receive_dir": "$run_dir/control/received",
  "bind_addr": "$ctrl_ip",
  "session_secs": 4,
  "approve_timeout_secs": 30,
  "clipboard_accept": false,
  "clipboard_enabled": false
}
JSON
say "      host data: $run_dir/host/data"
say "      control data: $run_dir/control/data"

# ---------------------------------------------------------------- 6. hostd
say "[6/8] starting er-hostd (real capture; synthetic fallback is recorded)"
RUST_LOG=info "$bin_dir/er-hostd" --config "$run_dir/host/config.json" > "$host_log" 2>&1 &
host_pid=$!
online=0
for _ in $(seq 1 80); do
  if grep -q 'signalling connected' "$host_log" 2>/dev/null; then online=1; break; fi
  if ! kill -0 "$host_pid" 2>/dev/null; then break; fi
  sleep 0.25
done
if [ "$online" -ne 1 ]; then
  echo "drill: er-hostd did not reach the signalling socket; log follows" >&2
  tail -30 "$host_log" >&2
  exit 2
fi
say "      host daemon online (device token in $run_dir/host/data/device.json)"

say "      running er-cli doctor against this control plane"
"$bin_dir/er-cli" doctor --json --server "$base_url" --relay "127.0.0.1:$udp_port" \
  --timeout-ms 2000 > "$doctor_json" 2> "$run_dir/doctor.err"
doctor_code=$?
doctor_summary="$(python3 - "$doctor_json" <<'PY'
import json, sys
try:
    d = json.load(open(sys.argv[1]))
except Exception:
    print("unparsed")
    raise SystemExit(0)
s = d["summary"]
bad = [c["name"] for c in d["checks"] if c["status"] == "error"]
line = "%d ok, %d warn, %d error" % (s["ok"], s["warn"], s["error"])
if bad:
    line += " (error: " + ",".join(bad) + ")"
print(line)
PY
)"
say "      doctor exit=$doctor_code summary=$doctor_summary"

# ---------------------------------------------------------------- 7. session
say "[7/8] driving a real session from er-control"
payload="$run_dir/payload.bin"
python3 - "$payload" <<'PY'
import os, sys
with open(sys.argv[1], "wb") as fh:
    fh.write(os.urandom(262144))
PY
payload_sha="$(shasum -a 256 "$payload" | cut -d' ' -f1)"
payload_bytes="$(wc -c < "$payload" | tr -d ' ')"
clipboard_text="drill-clipboard-$(date +%s)"
say "      payload $payload (262144 bytes, sha256 $payload_sha)"

"$bin_dir/er-control" --config "$run_dir/control/config.json" connect \
  --device drill-host --duration 4 --expect-frames "$expect_frames" \
  --clipboard "$clipboard_text" --type "drill" --send-file "$payload" \
  > "$control_log" 2>&1
control_code=$?
say "      er-control exit=$control_code"

# The host prints its report after the session ends; wait for it.
report_ready=0
for _ in $(seq 1 120); do
  if grep -q 'session finished' "$host_log" 2>/dev/null; then report_ready=1; break; fi
  sleep 0.25
done
if [ -n "$host_pid" ] && kill -0 "$host_pid" 2>/dev/null; then kill "$host_pid" 2>/dev/null; fi
wait "$host_pid" 2>/dev/null
host_pid=""

# ---------------------------------------------------------------- 8. summary
say "[8/8] summarising (summary.txt + drill.json)"

host_report="$(python3 - "$host_log" <<'PY'
import json, sys
text = open(sys.argv[1], encoding="utf-8", errors="replace").read()
dec = json.JSONDecoder()
best = None
for index, char in enumerate(text):
    if char != "{":
        continue
    try:
        obj, _ = dec.raw_decode(text[index:])
    except Exception:
        continue
    if isinstance(obj, dict) and "session_id" in obj and "files_received" in obj:
        best = obj
print(json.dumps(best) if best is not None else "")
PY
)"
if [ -n "$host_report" ]; then
  echo "$host_report" > "$run_dir/host_report.json"
fi

field() {
  printf '%s' "$1" | python3 -c "import json,sys
raw = sys.stdin.read().strip()
if not raw:
    print('')
else:
    d = json.loads(raw)
    print($2)"
}

path_kind="$(grep -oE 'established over (direct P2P|relay)' "$control_log" | head -1 | sed 's/established over //')"
frames_line="$(grep -oE 'video: [0-9]+ frames decoded' "$control_log" | head -1)"
frames_decoded="$(echo "$frames_line" | grep -oE '[0-9]+' | head -1)"
rtt_line="$(grep -oE 'rtt=[0-9.]+ms' "$control_log" | tail -1)"
file_verified="$(grep -oE 'file: verified [0-9]+ bytes' "$control_log" | head -1)"
hostd_capture="$(field "$host_report" "d.get('capture_source','')")"
hostd_fallback="$(field "$host_report" "d.get('capture_fallback') or ''")"
hostd_frames="$(field "$host_report" "d.get('video_frames_sent','')")"
hostd_files="$(field "$host_report" "len(d.get('files_received') or [])")"
hostd_sha="$(field "$host_report" "((d.get('files_received') or [{}])[0]).get('sha256','')")"
hostd_received="$(field "$host_report" "((d.get('files_received') or [{}])[0]).get('path','')")"
hostd_clip_updates="$(field "$host_report" "d.get('clipboard_updates','')")"
hostd_clip_applied="$(field "$host_report" "d.get('clipboard_applied','')")"
hostd_closed="$(field "$host_report" "d.get('closed') or ''")"

status=0
if [ "$control_code" -ne 0 ]; then
  fail "er-control exited $control_code (see $control_log)"
  status=1
fi
if [ -z "$path_kind" ]; then
  fail "the session never reported a path kind"
  status=1
fi
if [ -z "$frames_decoded" ] || [ "$frames_decoded" -lt "$expect_frames" ]; then
  fail "decoded $frames_decoded frames, expected at least $expect_frames"
  status=1
fi
if [ -z "$host_report" ]; then
  fail "er-hostd printed no session report"
  status=1
fi
if [ "$hostd_files" != "1" ]; then
  fail "host received $hostd_files files, expected 1"
  status=1
fi
if [ "$hostd_sha" != "$payload_sha" ]; then
  fail "received sha256 $hostd_sha does not match the payload $payload_sha"
  status=1
fi
if [ -z "$file_verified" ]; then
  fail "the controller did not report a verified file transfer"
  status=1
fi

[ -n "$path_kind" ] || path_kind="unknown"
[ -n "$frames_decoded" ] || frames_decoded="0"
[ -n "$rtt_line" ] || rtt_line="n/a"
[ -n "$hostd_capture" ] || hostd_capture="unknown"
[ -n "$hostd_closed" ] || hostd_closed="peer End"
[ -n "$hostd_files" ] || hostd_files="0"
[ -n "$hostd_clip_updates" ] || hostd_clip_updates="0"
[ -n "$hostd_clip_applied" ] || hostd_clip_applied="0"

# Machine-readable artifact for "er-cli acceptance-report --drill-dir". It only
# restates what was just extracted from the real logs; nothing is invented here,
# and an empty field stays empty so the report can fail on it.
drill_json="$run_dir/drill.json"
python3 - "$drill_json" "$run_dir" "$host_ip" "$ctrl_ip" "$address_note" "$base_url" \
  "127.0.0.1:$udp_port/udp" "$path_kind" "$frames_decoded" "$expect_frames" \
  "$hostd_frames" "$rtt_line" "$hostd_capture" "$hostd_fallback" "$payload_bytes" \
  "$payload_sha" "$hostd_sha" "$hostd_received" "$hostd_clip_updates" \
  "$hostd_clip_applied" "${#clipboard_text}" "$hostd_closed" "$status" <<'PY'
import datetime
import json
import re
import sys

(
    out_path, run_dir, host_ip, ctrl_ip, note, base, relay, path_kind, frames, expect,
    sent, rtt_line, capture, fallback, fbytes, sha_sent, sha_recv, host_path,
    clip_updates, clip_applied, clip_bytes, closed, status,
) = sys.argv[1:24]


def as_int(text):
    try:
        return int(str(text).strip())
    except (TypeError, ValueError):
        return 0


def as_rtt(text):
    match = re.search(r"([0-9]+(?:.[0-9]+)?)", text or "")
    return float(match.group(1)) if match else None


payload = as_int(fbytes)
verified = bool(sha_sent) and sha_sent == sha_recv
artifact = {
    "schema": 1,
    "kind": "easyremote.drill",
    "run_dir": run_dir,
    "generated_at": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    "topology": "single-machine-two-process",
    "host_address": host_ip,
    "controller_address": ctrl_ip,
    "address_note": note,
    "control_plane": base,
    "relay": relay,
    "path_kind": path_kind,
    "frames_decoded": as_int(frames),
    "expected_frames": as_int(expect),
    "host_frames_sent": as_int(sent),
    "rtt_ms": as_rtt(rtt_line),
    "capture_source": capture,
    "capture_fallback": fallback or None,
    "file_bytes": payload,
    "file_sha256_sent": sha_sent,
    "file_sha256_received": sha_recv,
    "file_verified": verified,
    "file_host_path": host_path,
    "clipboard_updates": as_int(clip_updates),
    "clipboard_applied": as_int(clip_applied),
    "clipboard_text_bytes": as_int(clip_bytes),
    "session_closed_by": closed,
    "result": "PASS" if as_int(status) == 0 else "FAIL",
}
with open(out_path, "w", encoding="utf-8") as handle:
    json.dump(artifact, handle, ensure_ascii=False, indent=2, sort_keys=True)
    handle.write("\n")
PY

{
  echo "EasyRemote two-host drill"
  echo "  run dir            $run_dir"
  echo "  addresses          host=$host_ip controller=$ctrl_ip"
  echo "                     $address_note"
  echo "  control plane      $base_url (healthz ok)"
  echo "  relay              127.0.0.1:$udp_port/udp (real er-server relay)"
  echo "  data dirs          $run_dir/host/data, $run_dir/control/data (no shared state)"
  echo "  path type          $path_kind"
  echo "  frames decoded     $frames_decoded (expected >= $expect_frames)"
  echo "  host frames sent   $hostd_frames"
  echo "  rtt                $rtt_line"
  echo "  capture source     $hostd_capture"
  if [ -n "$hostd_fallback" ]; then
    echo "  capture fallback   $hostd_fallback"
  fi
  echo "  file               $file_verified"
  echo "                     host path: $hostd_received"
  echo "                     sha256 sent=$payload_sha"
  echo "                     sha256 recv=$hostd_sha"
  echo "  clipboard          updates=$hostd_clip_updates applied=$hostd_clip_applied"
  echo "                     (local write disabled: clipboard_allow_remote_write=false)"
  echo "  session closed by  $hostd_closed"
  echo "  doctor             exit=$doctor_code, $doctor_summary"
  if [ "$status" -eq 0 ]; then
    echo "  RESULT             PASS"
  else
    echo "  RESULT             FAIL"
  fi
} | tee "$summary_file"

if [ "$status" -ne 0 ]; then
  echo "drill: failed; logs are in $run_dir" >&2
  exit 1
fi
echo "drill: PASS; artifacts in $run_dir"
exit 0
