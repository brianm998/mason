#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2659 exit test: a masond built without the `test-config` feature (every production build) ignores
# MASON_TEST_CONFIG and each of the old test-only variables. The daemon runs with all of them set to
# gate-changing values; `mason resources --json` must not report the CPU file as its source and the
# compile gate must not hold for the file's 100%.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2659.XXXXXX); daemon=""
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  rm -rf "$root"
}
trap cleanup EXIT
# A target directory of its own: this build has the feature off, the other scripts' builds have it on.
cargo build -q --target-dir target/s2659 -p mason-daemon -p mason-pipeline --bins
bin=$PWD/target/s2659/debug
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
fail() { set +e; echo "FAILED: $*" >&2; m resources >&2 2>&1; tail -20 "$root/masond.log" >&2; exit 1; }
mkdir -p "$root/c" "$root/d"
echo 100 > "$root/cpu"
echo "alpha 3 100" > "$root/disk"
printf 'cpu_file=%s\ndisk_file=%s\ndisk_every_ms=50\nhost_grace_ms=1\nlaunch_frozen_ms=1\nadhoc_exit_start=9999\nrun_stop_grace_ms=1\n' \
  "$root/cpu" "$root/disk" > "$root/test-config"
env \
  MASON_TEST_CONFIG="$root/test-config" MASON_CPU_FILE="$root/cpu" MASON_DISK_FILE="$root/disk" \
  MASON_DISK_EVERY_MS=50 MASON_HOST_GRACE_MS=1 MASON_LAUNCH_FROZEN_MS=1 MASON_ADHOC_EXIT_START=9999 \
  MASON_RUN_STOP_GRACE_MS=1 \
  "$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 \
  2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || exit 1

echo "== 1. the CPU reading is not the file the test config and MASON_CPU_FILE name"
src=$(m resources --json | python3 -I -c "import json,sys; print(json.load(sys.stdin)['cpu'].get('source'))")
[ "$src" != "file" ] || fail "the daemon read the CPU file (source $src)"
echo "   source $src"

echo "== 2. no STUCK line from the 3 GB disk file"
if m status | grep -q 'STUCK'; then fail "the disk file was read"; fi
echo "   none"
echo "OK s2659"
