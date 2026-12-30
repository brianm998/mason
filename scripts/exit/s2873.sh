#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s2873 exit test: the end of a testing pause (#2813). A real masond on a fake-host project
# with landing paused and one task waiting in landing; then, by the CLI:
#  1. `mason testing-pause start --set waiting` covers that one task;
#  2. landing resumes and the task lands;
#  3. the pause ended itself (status `ended`), the store holds a `TestingPauseEnded` event and a
#     full test of the project with trigger `testing-pause`.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2873.XXXXXX); daemon=""
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  for hd in "$root"/d/h; do target/debug/step-host-ctl reap "$hd" >/dev/null 2>&1; done
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --workspace --bins
bin=$PWD/target/debug
owner=${USER:-owner}
export MASON_AS="$owner"
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
jq_state() { sed -n 's/^  "state": "\(.*\)",$/\1/p'; }
fail() {
  set +e
  m task show 0 >&2 2>&1; m testing-pause status --project alpha --json >&2 2>&1
  tail -10 "$root/masond.log" >&2; echo "FAILED: $*" >&2; exit 1
}

echo "== setup: a repository whose landing window is long, so tasks wait in landing"
mkdir -p "$root/c/projects"
git init -q --bare -b main "$root/origin.git"
git clone -q "$root/origin.git" "$root/repo" 2>/dev/null
git -C "$root/repo" checkout -q -b main
mkdir -p "$root/repo/.mason" "$root/repo/src"
printf 'mode = "direct"\nwindow = "1s"\nmax_size = 10\n' > "$root/repo/.mason/landing.toml"
cat > "$root/repo/.mason/mason.toml" <<'TOML'
schema = 1
start = "develop"

[resource.compile]
count = 1

[resource.test-suite]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["checks"]
on_red = "develop"
max_rounds = 2
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.checks]
build = "true"
command = "echo 1..1; echo 'ok 1 - all'"
parser = "tap"
min_tests = 1
level = "unit"
uses = { test-suite = 1 }

[binding.unit]
when = ["development", "test_step"]

[impact]
"src/**" = ["checks"]
TOML
echo scratch > "$root/repo/README"
git -C "$root/repo" add -A
git -C "$root/repo" -c user.name=t -c user.email=t@t commit -qm "base"
git -C "$root/repo" push -q origin main
git -C "$root/repo" fetch -q origin

cat > "$root/agent.sh" <<'SH'
mkdir -p src
date +%s%N > "src/f$$.txt"
git add -A; git -c user.name=t -c user.email=t@t commit -qm "a change"
SH
step='[{"sh": "sh '"$root"'/agent.sh"}, {"call": {"tool": "run_check", "args": {"name": "tests"}}}, {"call": {"tool": "submit_change", "args": {"summary": "a change", "head": "$HEAD"}}}]'
cat > "$root/script.json" <<JSON
{"steps": {"develop": [$step, $step]}}
JSON
cat > "$root/c/projects/alpha.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "false"
claude_bin = "$bin/fake-claude"

[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML
"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || exit 1

# Landing is paused, so the task stays in the landing state, waiting.
m pause --project alpha --mode landing --for 1h > /dev/null
m task add "One" --project alpha --body "x" > /dev/null
end=$((SECONDS + 300))
until [ "$(m task show 0 --json 2>/dev/null | jq_state)" = landing ]; do
  [ $SECONDS -lt $end ] || fail "task 0 never reached landing"
  sleep 0.5
done

echo "== start: the one waiting task is the set"
m testing-pause start --project alpha --reason "exit test" --hours 1 --set waiting > /dev/null 2> "$root/start.err" || fail "start refused: $(tr '\n' ' ' < "$root/start.err")"
m testing-pause status --project alpha --json | grep -q '"set_size": 1' || fail "the set is not the one task"

echo "== land: resume landing; the last task of the set lands"
m resume --project alpha > /dev/null 2>&1 || fail "resume"
until [ "$(m task show 0 --json 2>/dev/null | jq_state)" = landed ]; do
  [ $SECONDS -lt $end ] || fail "task 0 never landed"
  sleep 0.5
done
until m testing-pause status --project alpha | grep -q 'ended'; do
  [ $SECONDS -lt $end ] || fail "the pause did not end itself"
  m testing-pause status --project alpha >/dev/null
  sleep 0.5
done

echo "== record: TestingPauseEnded and a full test with trigger testing-pause"
q() {
  python3 -I - "$root/d/store.db" "$1" <<'PY'
import sqlite3, sys
db = sqlite3.connect(sys.argv[1])
row = db.execute(sys.argv[2]).fetchone()
print(row[0] if row else 0)
PY
}
until [ "$(q "SELECT count(*) FROM full_tests WHERE trigger = 'testing-pause'")" -ge 1 ]; do
  [ $SECONDS -lt $end ] || fail "no full test with trigger testing-pause"
  sleep 0.5
done
[ "$(q "SELECT count(*) FROM events WHERE kind = 'testing_pause_ended'")" -eq 1 ] || fail "no single TestingPauseEnded event"
[ "$(q "SELECT count(*) FROM full_tests WHERE trigger = 'testing-pause'")" -eq 1 ] || fail "more than one full test"
echo "s2873 passed"
