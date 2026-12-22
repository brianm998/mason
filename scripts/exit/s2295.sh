#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2295 exit test (task 2268): the speed regression detector. A real masond with MASON's own
# project and no real agent. The store is seeded with seven days of a steady `test` step (10
# min) and a day where it doubles from 10:00 UTC, and a takeovers row at 09:55. Then:
#  1. `mason schedule run introspect` runs the cycle;
#  2. exactly one `slowdown` proposal is filed, naming the series and key (`step` `test`), the
#     10:00 start (not the hour it crossed the threshold) and the 09:55 takeover as a candidate
#     cause;
#  3. the daily rollups were written;
#  4. the detector, store and daemon tests for the same.
set -euo pipefail
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2295.XXXXXX); daemon=""
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  rm -rf "$root"
}
trap cleanup EXIT
. scripts/lib/e2e.sh
e2e_build --features mason-daemon/test-config --workspace --bins
bin=$PWD/target/debug
owner=${USER:-owner}
# The command line of a task's step calls itself that task's agent; here it is a person's.
unset MASON_TASK MASON_AS MASON_REASON
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
fail() { echo "FAILED: $*" >&2; set +e; m proposals >&2 2>&1; tail -30 "$root/masond.log" >&2; exit 1; }

echo "== setup: MASON's own repository and a daemon"
git init -q --bare -b main "$root/mason-origin.git"
git clone -q "$root/mason-origin.git" "$root/mason" 2>/dev/null
git -C "$root/mason" checkout -q -b main
mkdir -p "$root/mason/.mason" "$root/mason/crates/daemon/src"
cat > "$root/mason/.mason/mason.toml" <<'TOML'
schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
TOML
printf 'mode = "direct"\n' > "$root/mason/.mason/landing.toml"
echo "// the timing pass" > "$root/mason/crates/daemon/src/timings.rs"
git -C "$root/mason" add -A
git -C "$root/mason" -c user.name=t -c user.email=t@t commit -qm init
git -C "$root/mason" push -q origin main
git -C "$root/mason" checkout -q -b owner-work
mkdir -p "$root/c/projects"
cat > "$root/c/projects/mason.toml" <<TOML
path = "$root/mason"
base = "main"
remote = "origin"
test = "true"
claude_bin = "$bin/fake-claude"
[self]
max_open = 20
per_week = 50
max_steps = 500
TOML
# The cycle runs only when asked: its own interval is an hour.
"$bin/masond" --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 \
  --introspect-ms 3600000 --owner "$owner" --port 0 2>>"$root/masond.log" &
daemon=$!
until m status >/dev/null 2>&1; do kill -0 "$daemon" || fail "masond exited"; sleep 0.1; done
m pause --mode claims --for 2h >/dev/null

# The start is 10:00 UTC today, or yesterday when today's is not yet 2 minutes past. Within
# ten minutes before 10:00, yesterday's would fall out of the last 24 h: wait for today's.
wait_s=$(python3 -I -c '
import time
now = time.time(); day = now - now % 86400; ten = day + 10 * 3600
print(int(ten + 120 - now) + 1 if ten - 600 <= now < ten + 120 else 0)')
if [ "$wait_s" -gt 0 ]; then echo "   waiting ${wait_s}s for 10:02 UTC"; sleep "$wait_s"; fi

echo "== 1. seven steady days, then the test step doubles from 10:00 UTC; a takeover at 09:55"
python3 -I - "$root/d/store.db" <<'PY'
import sqlite3, sys, time
H, D = 3_600_000, 86_400_000
now = int(time.time() * 1000)
day = now - now % D
start = day + 10 * H if now >= day + 10 * H + 120_000 else day - D + 10 * H
assert now - 24 * H < start < now, (now, start)
c = sqlite3.connect(sys.argv[1], timeout=30)
rows = []
at = (now - 8 * D) - (now - 8 * D) % H + 7 * 60_000
while at < start:
    rows.append((f"seed:{at}", at, 600_000))
    at += H
n = 40
first = start + 1000
for i in range(n):
    t = first + (now - 1000 - first) * i // n
    rows.append((f"seed:slow:{i}", t, 1_200_000))
c.executemany(
    "INSERT INTO timing_samples(src, at, project, series, key, value) VALUES (?, ?, 'mason', 'step', 'test', ?)",
    rows)
c.execute("INSERT INTO takeovers(at_ms, from_sha, to_sha, kind, served_ms, body) VALUES (?, 'aaaaaaa1', 'bbbbbbb2', 'planned', 0, '{}')",
          (start - 5 * 60_000,))
c.commit()
print(f"   {len(rows)} samples, start {time.strftime('%Y-%m-%d %H:%M', time.gmtime(start / 1000))} UTC")
PY

echo "== 2. the introspection cycle files one slowdown"
m schedule run introspect | sed 's/^/   /'
props=$(m proposals --json)
ids=$(printf '%s' "$props" | python3 -I -c '
import json, sys
j = json.load(sys.stdin)
rows = j if isinstance(j, list) else j.get("proposals", [])
print(" ".join(str(r["task"]) for r in rows if "Slower step `test`" in r.get("title", "")))')
[ -n "$ids" ] || fail "no slowdown proposal"
[ "$(echo "$ids" | wc -w | tr -d ' ')" = 1 ] || fail "more than one slowdown proposal: $ids"
show=$(m task show "$ids" --json)
printf '%s' "$show" | python3 -I -c '
import json, sys
t = json.dumps(json.load(sys.stdin))
need = ["Slower step `test`", "10:00 UTC", "09:55 UTC takeover", "bbbbbbb2", "the same work got slower", "duration_median_ms"]
miss = [n for n in need if n not in t]
if miss:
    print("missing:", miss, file=sys.stderr)
    sys.exit(1)
' || { m task show "$ids" >&2; fail "the proposal does not say what it should"; }
m task show "$ids" | sed -n '1,4p' | sed 's/^/   | /'

echo "== 3. the daily rollups"
python3 -I - "$root/d/store.db" <<'PY' || fail "no rollups"
import sqlite3, sys
c = sqlite3.connect(sys.argv[1], timeout=30)
n = c.execute("SELECT COUNT(*) FROM timing_rollups WHERE project='mason' AND series='step' AND key='test'").fetchone()[0]
assert n >= 8, n
print(f"   {n} daily rollups of step:test")
PY

echo "== 4. the tests"
[ -n "${MASON_TESTS_ALREADY_RAN:-}" ] || cargo test -q -p mason-core --lib introspect::tests::
[ -n "${MASON_TESTS_ALREADY_RAN:-}" ] || cargo test -q -p mason-store --test timings
[ -n "${MASON_TESTS_ALREADY_RAN:-}" ] || cargo test -q -p mason-daemon --lib timings::
echo "s2295 OK"
