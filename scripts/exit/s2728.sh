#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2728 exit test: a body that says "Start after #N" in its Coordinate paragraph, filed without
# --after N, is answered with a warning naming N (and refused with --strict-after). A real masond
# with one scratch project; the first task is only proposed, so it stays unlanded.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2728.XXXXXX); daemon=""
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  pkill -9 -f "$root" 2>/dev/null || true
  for f in "$root"/d/h/*/host.kv; do
    [ -e "$f" ] || continue
    for k in host_pid child_pid; do pid=$(sed -n "s/^$k=//p" "$f"); [ "${pid:-0}" -gt 1 ] 2>/dev/null || continue; kill -9 "-$pid" 2>/dev/null || kill -9 "$pid" 2>/dev/null || true; done
  done
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=$PWD/target/debug
owner=${USER:-owner}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
fail() { set +e; echo "FAILED: $*" >&2; m task list >&2 2>&1; tail -20 "$root/masond.log" >&2; exit 1; }
task_id() { sed -n 's/.*#\([0-9]*\).*/\1/p'; }
wait_for() {  # SECONDS DESCRIPTION COMMAND...
  local end=$((SECONDS + $1)) what=$2; shift 2
  until "$@"; do [ $SECONDS -lt $end ] || fail "timed out waiting for $what"; sleep 0.2; done
}
field() { m task show "$1" --json | sed -n "s/^  \"$2\": \"\(.*\)\",\{0,1\}\$/\1/p" | head -1; }
state_is() { [ "$(field "$1" state)" = "$2" ]; }

mkdir -p "$root/c/projects" "$root/d"
git init -q --bare -b main "$root/p.git"
git clone -q "$root/p.git" "$root/p" 2>/dev/null
git -C "$root/p" checkout -q -b main
mkdir -p "$root/p/.mason"
cat > "$root/p/.mason/mason.toml" <<'TOML'
schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
max_rounds = 2
on_red = "develop"
next = "land"

[step.land]
type = "landing"
category = "landing"
TOML
echo base > "$root/p/base.txt"
git -C "$root/p" add -A
git -C "$root/p" -c user.name=t -c user.email=t@t commit -qm init
git -C "$root/p" push -q origin main

python3 - "$root" <<'PY'
import json, sys
root = sys.argv[1]
commit = {"sh": "f=$(mktemp ./f-XXXXXX) && echo x > $f && git add -A && git -c user.name=t -c user.email=t@t commit -qm change"}
submit = {"call": {"tool": "submit_change", "args": {"summary": "done", "head": "$HEAD"}}}
json.dump({"steps": {"develop": [[commit, submit]]}}, open(f"{root}/p.json", "w"))
PY
# The test passes at once unless the hold file exists, then it waits for it to go.
cat > "$root/c/projects/p.toml" <<TOML
path = "$root/p"
base = "main"
remote = "origin"
test = "while [ -e $root/hold ]; do sleep 0.2; done"
claude_bin = "$bin/fake-claude"
step_timeout_s = 600
[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/p.json"
TOML

"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --max-concurrent 4 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || exit 1

echo "== the warning names the first task"
a=$(m task add "first" --project p --proposed --body x | task_id)
body=$'Needs the first.\n\n**Coordinate.** Start after #'"$a"$' has landed.\n\n**Tests.** none\n'
m task add "second" --project p --explored --body "$body" >"$root/add.out" 2>&1 || fail "add failed: $(cat "$root/add.out")"
grep -q "warning: .*#$a" "$root/add.out" || fail "no warning naming #$a: $(cat "$root/add.out")"
echo "   $(grep warning "$root/add.out")"

echo "== --after silences it"
m task add "third" --project p --explored --after "$a" --body "$body" >"$root/add2.out" 2>&1 || fail "add failed: $(cat "$root/add2.out")"
if grep -q warning "$root/add2.out"; then fail "warned although --after was given"; fi

echo "== --strict-after refuses"
if m task add "fourth" --project p --explored --strict-after --body "$body" >"$root/add3.out" 2>&1; then fail "strict add was accepted"; fi

trap - EXIT; cleanup
echo "s2728 OK"
