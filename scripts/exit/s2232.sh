#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2232 exit test (#2198): a real masond with `[nodes] coordinator_only = true` and the
# `test-suite` limit at 0. `mason run --needs test-suite -- <cmd>` is refused at once: it exits
# 78 with a message naming `test-suite` and coordinator_only, and the command never runs. The
# same request without the switch queues (it is an owner's pause), and is refused on its next
# poll once the switch goes on.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"

root=$(mktemp -d /tmp/mason-s2232.XXXXXX); daemon=""; waiter=""
e2e_env "$root"
cleanup() {
  if [ -n "$waiter" ]; then kill -9 "$waiter" 2>/dev/null || true; fi
  if [ -n "$daemon" ]; then kill -9 "$daemon" 2>/dev/null || true; wait "$daemon" 2>/dev/null || true; fi
  rm -rf "$root" 2>/dev/null || true
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config -p mason-daemon -p mason-pipeline --bins
bin=target/debug
cdir="$root/c"; mkdir -p "$cdir/projects"
printf '[nodes]\ncoordinator_only = true\n' > "$cdir/daemon.toml"
unset MASON_TASK MASON_HELD CLAUDECODE
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$cdir" "$@"; }
die() { echo "$1" >&2; tail -20 "$root/masond.log" >&2 || true; exit 1; }
: > "$root/masond.log"
"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$cdir" --heartbeat-ms 100 --sweep-ms 3600000 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || die "masond did not start"
m resources limit test-suite 0 >/dev/null

echo "== coordinator_only: refused at once, the command never runs"
set +e
m run --needs test-suite -- touch "$root/ran" 2>"$root/run.err"
code=$?
set -e
[ "$code" = 78 ] || { cat "$root/run.err" >&2; die "mason run exited $code, not 78"; }
grep -qF 'test-suite' "$root/run.err" || die "the refusal does not name test-suite: $(cat "$root/run.err")"
grep -qF 'coordinator_only' "$root/run.err" || die "the refusal does not name coordinator_only: $(cat "$root/run.err")"
[ ! -e "$root/ran" ] || die "the command ran"
m --help 2>&1 | grep -qF 'exits 78' || die "mason --help does not document exit 78"

echo "== without the switch it queues; switched on, its next poll refuses it"
printf '[nodes]\ncoordinator_only = false\n' > "$cdir/daemon.toml"
m run --needs test-suite -- touch "$root/ran" 2>"$root/wait.err" &
waiter=$!
end=$((SECONDS + 60))
until grep -qF 'mason: ' "$root/wait.err"; do
  kill -0 "$waiter" 2>/dev/null || die "mason run ended without the switch: $(cat "$root/wait.err")"
  [ $SECONDS -lt $end ] || die "mason run did not queue: $(cat "$root/wait.err")"
  sleep 0.1
done
printf '[nodes]\ncoordinator_only = true\n' > "$cdir/daemon.toml"
set +e
wait "$waiter"
code=$?
set -e
waiter=""
[ "$code" = 78 ] || { cat "$root/wait.err" >&2; die "the waiting run exited $code, not 78"; }
grep -qF 'coordinator_only' "$root/wait.err" || die "no refusal: $(cat "$root/wait.err")"
[ ! -e "$root/ran" ] || die "the command ran"
echo "OK s2232"
