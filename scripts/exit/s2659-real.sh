#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2659 real check: a masond built with `--features test-config` reads MASON_TEST_CONFIG, and the old
# variables change nothing in it. Not run by the runner (it builds a second, feature-on masond).
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2659r.XXXXXX); daemon=""
e2e_env "$root"
cleanup() { [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true; rm -rf "$root"; }
trap cleanup EXIT
cargo build -q --target-dir target/s2659-real --features mason-daemon/test-config -p mason-daemon -p mason-pipeline --bins
bin=$PWD/target/s2659-real/debug
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
mkdir -p "$root/c" "$root/d"
echo 37 > "$root/cpu"; echo 99 > "$root/old-cpu"
printf 'cpu_file=%s\n' "$root/cpu" > "$root/test-config"
env MASON_TEST_CONFIG="$root/test-config" MASON_CPU_FILE="$root/old-cpu" \
  "$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 \
  2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || exit 1
out=$(m resources --json | python3 -I -c "import json,sys; c=json.load(sys.stdin)['cpu']; print(c.get('source'), c.get('busy_pct'))")
[ "$out" = "file 37" ] || { echo "FAILED: expected 'file 37', got '$out'" >&2; exit 1; }
echo "RESULT s2659-real: ok (MASON_TEST_CONFIG read, the old variable ignored)"
