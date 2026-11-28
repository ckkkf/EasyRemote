#!/usr/bin/env bash
# One-command local acceptance for EasyRemote: doctor -> selftest -> drill -> report.
#
# Steps (all real, nothing mocked):
#   0. build the four binaries (debug profile; release builds are off-limits here)
#   1. start a real er-server with ephemeral ports and fresh secrets
#   2. er-cli doctor against that control plane   -> target/acceptance/doctor.json
#   3. er-cli selftest (loopback session)         -> target/acceptance/selftest.json
#   4. scripts/drill_two_hosts.sh (two nodes)     -> target/drill/latest/drill.json
#   5. er-cli acceptance-report folds 2..4 into   -> docs/operations/acceptance-report.md
#                                                    + target/acceptance/acceptance.json
#
# The report marks anything that could not be collected as SKIPPED with the
# reason. Cross-network acceptance (two physical devices behind two NATs) is
# always SKIPPED here: one machine cannot produce it. The manual is
# docs/operations/cross-network-acceptance.md.
#
# Usage: scripts/acceptance.sh [--frames N] [--help]
#   --frames N   decoded frames the drill must reach (default 10)
#
# Exit codes: 0 acceptance passed, 1 an acceptance item failed, 2 the environment
# could not run the suite (build failed, control plane did not start, report
# could not be produced).
set -uo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo_root" || exit 2

expect_frames=10
while [ $# -gt 0 ]; do
  case "$1" in
    --frames) expect_frames="$2"; shift 2 ;;
    -h|--help) sed -n '2,26p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "acceptance: unknown argument $1" >&2; exit 2 ;;
  esac
done

run_dir="$repo_root/target/acceptance"
rm -rf "$run_dir"
mkdir -p "$run_dir"

doctor_json="$run_dir/doctor.json"
selftest_json="$run_dir/selftest.json"
report_json="$run_dir/acceptance.json"
report_md="$repo_root/docs/operations/acceptance-report.md"
report_log="$run_dir/acceptance-report.log"

say() { echo "[acceptance] $*"; }
die() { echo "[acceptance] $*" >&2; exit 2; }

server_pid=""
cleanup() {
  if [ -n "$server_pid" ] && kill -0 "$server_pid" 2>/dev/null; then
    kill "$server_pid" 2>/dev/null
  fi
  wait 2>/dev/null
}
trap cleanup EXIT

# ------------------------------------------------------------------ 0. build
say "[0/6] building er-server er-hostd er-control er-cli (debug)"
cargo build -q -p er-server -p er-hostd -p er-control -p er-cli || die "cargo build failed"
bin_dir="$repo_root/target/debug"
for name in er-server er-hostd er-control er-cli; do
  [ -x "$bin_dir/$name" ] || die "$bin_dir/$name is missing"
done

# ------------------------------------------------------- 1. control plane
say "[1/6] starting a real control plane (ephemeral TCP port, fresh secrets)"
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
[ -n "$tcp_port" ] && [ -n "$udp_port" ] || die "could not reserve ports"
base_url="http://127.0.0.1:$tcp_port"
relay="127.0.0.1:$udp_port"

cat > "$run_dir/server.json" <<JSON
{
  "bind": "127.0.0.1:$tcp_port",
  "db_path": "$run_dir/server.db",
  "jwt_secret": "$(openssl rand -hex 24)",
  "ticket_secret": "$(openssl rand -hex 24)",
  "relay_bind": "$relay",
  "relay_endpoint": "$relay",
  "relay_enabled": true,
  "require_approval": true,
  "session_ttl": 600,
  "ticket_ttl": 120,
  "log_level": "info"
}
JSON
RUST_LOG=info "$bin_dir/er-server" --config "$run_dir/server.json" > "$run_dir/server.log" 2>&1 &
server_pid=$!
healthy=0
for _ in $(seq 1 60); do
  if curl -fsS "$base_url/api/v1/healthz" >/dev/null 2>&1; then healthy=1; break; fi
  if ! kill -0 "$server_pid" 2>/dev/null; then break; fi
  sleep 0.25
done
if [ "$healthy" -ne 1 ]; then
  tail -20 "$run_dir/server.log" >&2
  die "control plane did not become healthy on $base_url"
fi
say "      control plane $base_url, relay $relay/udp"

# ---------------------------------------------------------------- 2. doctor
say "[2/6] running doctor against that control plane"
"$bin_dir/er-cli" doctor --json --server "$base_url" --relay "$relay" \
  --timeout-ms 2000 > "$doctor_json" 2> "$run_dir/doctor.err"
doctor_code=$?
if [ ! -s "$doctor_json" ]; then
  tail -20 "$run_dir/doctor.err" >&2
  die "doctor produced no JSON report"
fi
say "      doctor exit=$doctor_code -> $doctor_json"

# -------------------------------------------------------------- 3. selftest
say "[3/6] running the loopback selftest"
"$bin_dir/er-cli" selftest --json > "$selftest_json" 2> "$run_dir/selftest.err"
selftest_code=$?
if [ ! -s "$selftest_json" ]; then
  tail -20 "$run_dir/selftest.err" >&2
  die "selftest produced no JSON report"
fi
say "      selftest exit=$selftest_code -> $selftest_json"

# The control plane is not needed anymore; the drill starts its own.
kill "$server_pid" 2>/dev/null
wait "$server_pid" 2>/dev/null
server_pid=""

# ----------------------------------------------------------------- 4. drill
say "[4/6] running the two-node drill (real server, real hostd, real control)"
"$repo_root/scripts/drill_two_hosts.sh" --frames "$expect_frames" > "$run_dir/drill.log" 2>&1
drill_code=$?
say "      drill exit=$drill_code (log: $run_dir/drill.log)"
case "$drill_code" in
  0) ;;
  1) say "      the drill reported a failed assertion; the report will carry it" ;;
  *) say "      the drill could not run here; its section will be SKIPPED" ;;
esac
drill_dir="$repo_root/target/drill/latest"
if [ ! -f "$drill_dir/drill.json" ]; then
  say "      no $drill_dir/drill.json; the report will mark the drill SKIPPED"
fi

# ---------------------------------------------------------------- 5. report
say "[5/6] folding everything into the acceptance report"
"$bin_dir/er-cli" acceptance-report \
  --doctor-json "$doctor_json" \
  --selftest-json "$selftest_json" \
  --drill-dir "$drill_dir" \
  --md "$report_md" \
  --json-out "$report_json" > "$report_log" 2>&1
report_code=$?
if [ ! -s "$report_json" ]; then
  tail -30 "$report_log" >&2
  die "acceptance-report produced no JSON document"
fi

# --------------------------------------------------------------- 6. verdict
say "[6/6] verdict"
conclusion="$(python3 - "$report_json" <<'PY'
import json, sys
data = json.load(open(sys.argv[1]))
c = data["conclusion"]
print(c["local_headline"])
print(c["cross_network_headline"])
PY
)"
echo "$conclusion"
say "markdown  $report_md"
say "json      $report_json"
say "drill dir $drill_dir"
say "artifacts $run_dir"

case "$report_code" in
  0) say "RESULT PASS"; exit 0 ;;
  1) say "RESULT FAIL"; exit 1 ;;
  *) say "RESULT INCOMPLETE (exit $report_code)"; exit "$report_code" ;;
esac
