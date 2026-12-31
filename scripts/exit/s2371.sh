#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2371 exit test (task 2328, decision 2146): the owner can untick an owner-action item, and the
# last tick does not close the task at once. A real masond on a scratch project; the owner files
# a two-item manual owner-action task, ticks both with `mason task tick`, `mason task show` says
# it is still open and closing, `mason task untick` takes one back and `task show` says 1 of 2
# done and open. The default grace (60 s) is never waited for. No model, no network, no timing
# assertions.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2371.XXXXXX); daemon=""
e2e_env "$root"
cleanup() {
  if [ -n "$daemon" ]; then kill -9 "$daemon" 2>/dev/null || true; wait "$daemon" 2>/dev/null || true; fi
  [ -x target/debug/step-host-ctl ] && target/debug/step-host-ctl reap "$root/d/h" >/dev/null 2>&1 || true
  rm -rf "$root"
}
trap cleanup EXIT
fail() { echo "FAILED: $*" >&2; tail -20 "$root/masond.log" >&2 || true; exit 1; }
cargo build -q --features mason-daemon/test-config -p mason-daemon -p mason-pipeline -p mason-adapters --bins
bin=$PWD/target/debug
owner=${USER:-owner}
cdir=$root/c; mkdir -p "$cdir/projects"
m() { MASON_AS="$owner" "$bin/mason" --data-dir "$root/d" --config-dir "$cdir" "$@"; }

echo '{"steps": {}}' > "$root/script.json"
git init -q --bare -b main "$root/o.git"
git clone -q "$root/o.git" "$root/r" 2>/dev/null
git -C "$root/r" checkout -q -b main
echo base > "$root/r/README"
git -C "$root/r" add -A
git -C "$root/r" -c user.name=t -c user.email=t@t commit -qm base
git -C "$root/r" push -q origin main
git -C "$root/r" checkout -q -b owner-work
cat > "$cdir/projects/one.toml" <<TOML
path = "$root/r"
base = "main"
remote = "origin"
test = "true"
claude_bin = "$bin/fake-claude"
[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML

"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$cdir" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || fail "masond did not start"

cat > "$root/items.json" <<'JSON'
[{"name": "First", "scope": "manual", "how": "do the first step"},
 {"name": "Second", "scope": "manual", "how": "do the second step"}]
JSON
oa=$(m --json task add "Two steps" --project one --body "Two steps only the owner can do." --owner-action "$root/items.json" | sed -n 's/.*"task": *\([0-9][0-9]*\).*/\1/p' | head -1)
[ -n "$oa" ] || fail "the owner-action task was not filed"

echo "== both ticks: still open and closing"
m task tick "$oa" First >/dev/null || fail "tick First"
out=$(m task tick "$oa" Second) || fail "tick Second"
echo "$out" | grep -q "closes in" || fail "the last tick does not say the task is closing: $out"
show=$(m task show "$oa") || fail "task show"
echo "$show" | grep -q "2 of 2 done" || fail "not 2 of 2 done: $show"
echo "$show" | grep -q "closes in" || fail "task show does not say it is closing: $show"
echo "$show" | grep -q "undo: mason task untick $oa Second" || fail "no undo command: $show"
if echo "$show" | grep -qi "landed"; then fail "the task closed at once: $show"; fi

echo "== untick one: 1 of 2 done and open"
m task untick "$oa" Second >/dev/null || fail "untick Second"
show=$(m task show "$oa") || fail "task show"
echo "$show" | grep -q "1 of 2 done" || fail "not 1 of 2 done: $show"
if echo "$show" | grep -q "closes in"; then fail "still closing after the undo: $show"; fi
echo "$show" | grep -q "queued" || fail "the task is not open: $show"

echo "== an untick of an item that is not ticked is refused"
if m task untick "$oa" Second >"$root/r.out" 2>&1; then fail "untick of an open item was accepted"; fi
grep -q "Cannot untick Second on task #$oa" "$root/r.out" || fail "refusal text: $(cat "$root/r.out")"
echo "s2371 passed"
