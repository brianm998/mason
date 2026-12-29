#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1410-real: a real daemon with the scripted agent. The task adds a test that fails every other
# run; its test step must report it as a flaky new test (decision 1400). Needs no real service,
# person or device; it is not part of the exit-script run, so run it by hand.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s1410.XXXXXX); daemon=""
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  for hd in "$root"/d/h/*; do [ -d "$hd" ] && target/debug/step-host-ctl reap "$hd" >/dev/null 2>&1 || true; done
  rm -rf "$root"
}
trap cleanup EXIT

cargo build -q --features mason-daemon/test-config --workspace --bins
bin=${CARGO_TARGET_DIR:-target}/debug
case "$bin" in /*) ;; *) bin="$PWD/$bin" ;; esac
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }

git init -q --bare -b main "$root/origin.git"
git clone -q "$root/origin.git" "$root/repo" 2>/dev/null
git -C "$root/repo" checkout -q -b main
mkdir -p "$root/repo/.mason" "$root/repo/tests"
cat > "$root/repo/.mason/mason.toml" <<'TOML'
schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["checks"]
gates = ["repeat_new"]
repeat_new = "report"
on_red = "develop"
max_rounds = 2
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.checks]
command = "sh run.sh"
rerun = "sh run.sh {tests}"
parser = "regex"
pass_regex = '^test (.+) \.\.\. ok(?: <[0-9.]+s>)?$'
fail_regex = '^test (.+) \.\.\. FAILED(?: <[0-9.]+s>)?$'
min_tests = 1
level = "unit"
TOML
cat > "$root/repo/run.sh" <<'SH'
#!/bin/sh
names="$*"
[ -z "$names" ] && names=$(ls tests)
rc=0
for t in $names; do
  if sh "tests/$t"; then echo "test $t ... ok <0.010s>"; else echo "test $t ... FAILED <0.010s>"; rc=1; fi
done
exit $rc
SH
echo true > "$root/repo/tests/old"
git -C "$root/repo" add -A
git -C "$root/repo" -c user.name=t -c user.email=t@t commit -qm init
git -C "$root/repo" push -q origin main
git -C "$root/repo" checkout -q -b owner-work

# The scripted agent adds a test that passes on its odd runs and fails on its even ones.
cat > "$root/agent.sh" <<SH
set -e
echo 'n=\$(cat $root/count 2>/dev/null || echo 0); n=\$((n+1)); echo \$n > $root/count; [ \$((n % 2)) = 1 ]' > tests/every_other
git add -A; git -c user.name=t -c user.email=t@t commit -qm "add a test that fails every other run"
SH
cat > "$root/script.json" <<JSON
{"steps": {"develop": [
  [{"sh": "sh $root/agent.sh"}, {"call": {"tool": "submit_change", "args": {"summary": "added a test", "head": "\$HEAD"}}}]
]}}
JSON
mkdir -p "$root/c/projects"
cat > "$root/c/projects/scratch.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "false"
claude_bin = "$bin/fake-claude"
[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
[introspect]
analyst = false
TOML

"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --env-retry-ms 300 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || exit 1

m task add "A test that fails every other run" --project scratch --body x --explored >/dev/null
state() { m task show 0 --json 2>/dev/null | sed -n 's/^  "state": "\(.*\)",$/\1/p'; }
end=$((SECONDS + 300))
until [ "$(state)" = landed ]; do
  [ $SECONDS -lt $end ] || { echo "timed out waiting for the task to land" >&2; m task show 0 >&2 || true; tail -50 "$root/masond.log" >&2; exit 1; }
  sleep 0.2
done
m task show 0 | grep 'tests '
m task show 0 | grep -q 'flaky new test: every_other' || { echo "the test step did not report the flaky new test" >&2; exit 1; }
echo "RESULT s1410-real: the test step reported 'flaky new test: every_other'"
