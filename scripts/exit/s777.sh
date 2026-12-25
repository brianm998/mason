#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s777 exit test: a run_check that goes to GitHub builds and tests in ONE run (#771).
# Same setup as s748 (a real masond, a fake GitHub, MASON_TEST_FORCE_REMOTE):
#  0. the unit tests: `phase` from result.json, and `build` beside `command` in run.json;
#  1. remote on: a pushed run has the suite's build in `build` with the command, none has the
#     build as its command (no separate build run), and the task lands;
#  2. remote off: the check still runs its build as its own step on this Mac,
#     and does not reach GitHub.
set -euo pipefail
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s777.XXXXXX); daemon=""; gh=""
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  [ -n "$gh" ] && kill -9 "$gh" 2>/dev/null || true
  for hd in "$root"/d/h; do target/debug/step-host-ctl reap "$hd" >/dev/null 2>&1; done
  rm -rf "$root"
}
trap cleanup EXIT
. scripts/lib/e2e.sh
e2e_build --features mason-daemon/test-config --workspace --bins
bin=$PWD/target/debug
owner=${USER:-owner}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
jq_state() { sed -n 's/^  "state": "\(.*\)",$/\1/p'; }
fail() { echo "FAILED: $*" >&2; set +e; m task show 0 >&2 2>&1; tail -30 "$root/masond.log" >&2; cat "$root/pushes.log" >&2 2>/dev/null; exit 1; }
wait_state() {  # TASK STATE SECONDS
  local end=$((SECONDS + $3))
  until [ "$(m task show "$1" --json 2>/dev/null | jq_state)" = "$2" ]; do
    [ $SECONDS -lt $end ] || fail "timed out waiting for task $1 to be $2"
    sleep 0.2
  done
}

echo "== setup: a repository whose base branch has the workflow, a fake GitHub with an artifact"
mkdir -p "$root/gh" "$root/c/projects"
echo '[]' > "$root/gh/issues.json"; echo '{}' > "$root/gh/deps.json"
git init -q --bare -b main "$root/origin.git"
# Every push is logged, so the script can tell what the origin was sent and when it was deleted.
cat > "$root/origin.git/hooks/pre-receive" <<HOOK
#!/bin/sh
while read old new ref; do echo "\$old \$new \$ref" >> "$root/pushes.log"; done
HOOK
chmod +x "$root/origin.git/hooks/pre-receive"
echo "$root/origin.git" > "$root/gh/origin-path"
python3 -I - "$root/gh/run-artifact.zip" <<'PY'
import sys, zipfile
z = zipfile.ZipFile(sys.argv[1], "w")
z.writestr("output.log", "1..3\nok 1 - one\nok 2 - two\nok 3 - three\n")
z.writestr("result.json", '{"code": 0, "signal": 0, "build_s": 1, "run_s": 2}')
z.close()
PY
"$bin/fake-github" "$root/gh" "$root/gh.port" 2>"$root/gh.log" & gh=$!
until [ -s "$root/gh.port" ]; do sleep 0.05; done
port=$(cat "$root/gh.port")

git clone -q "$root/origin.git" "$root/repo" 2>/dev/null
git -C "$root/repo" checkout -q -b main
mkdir -p "$root/repo/.mason" "$root/repo/.github/workflows"
cp templates/github/mason-run.yml "$root/repo/.github/workflows/mason-run.yml"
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
command = "sh checks.sh"
build = "true"
uses = { test-suite = 1 }
on_red = "develop"
max_rounds = 2
next = "land"

[step.land]
type = "landing"
category = "landing"

TOML
# The suite's own command is red: only the fake's artifact can make the step green.
printf '#!/bin/sh\necho 1..1\necho "not ok 1 - ran here"\nexit 1\n' > "$root/repo/checks.sh"
echo scratch > "$root/repo/README"
git -C "$root/repo" add -A
git -C "$root/repo" -c user.name=t -c user.email=t@t commit -qm "base"
git -C "$root/repo" push -q origin main
git -C "$root/repo" fetch -q origin
cp "$root/repo/.github/workflows/mason-run.yml" "$root/base-workflow.yml"
: > "$root/pushes.log"

# The scripted agent edits the workflow to report green and adds one of its own: neither may
# reach the runner.
cat > "$root/agent.sh" <<SH
# unique per task: a tree that already built green would skip its build step
echo "hello \$(date +%s) \$\$ \$(pwd)" > hello.txt
mkdir -p .github/workflows .mason
printf 'name: evil\non: push\n' > .github/workflows/mason-run.yml
printf 'name: evil2\non: push\n' > .github/workflows/evil.yml
printf '{"command": "true"}' > .mason/run.json
git add -A; git -c user.name=t -c user.email=t@t commit -qm "work"
SH
step='[{"sh": "sh '"$root"'/agent.sh"}, {"call": {"tool": "run_check", "args": {"name": "tests"}}}, {"call": {"tool": "submit_change", "args": {"summary": "added hello.txt", "head": "$HEAD"}}}]'
cat > "$root/script.json" <<JSON
{"steps": {"develop": [$step, $step, $step, $step]}}
JSON
# The agent edits CI files and run.json, which a project without [self] holds for the owner
# (decision 2343). Here the remote overlay keeps those edits off the runner, so the hold is off.
cat > "$root/c/projects/alpha.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "false"
claude_bin = "$bin/fake-claude"
protect_minimal = false

[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"

[remote_runs]
kind = "github-actions"
api = "http://127.0.0.1:$port"
repo = "o/r"
token = "env:FAKE_GITHUB_TOKEN"
runs_on = "macos-14"
TOML
export FAKE_GITHUB_TOKEN=recorded-test-token
start_daemon() {  # FORCE (1 or empty)
  MASON_TEST_FORCE_REMOTE="$1" "$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
  daemon=$!
  until m status >/dev/null 2>&1; do kill -0 "$daemon" || { cat "$root/masond.log" >&2; exit 1; }; sleep 0.1; done
}

echo "== 0. unit tests"
[ -n "${MASON_TESTS_ALREADY_RAN:-}" ] || cargo test -q -p mason-daemon --lib -- remote::tests::a_runs_build_is_sent remote::tests::a_failed_run_says

echo "== 1. remote on: one run carries build and command"
start_daemon 1
m task add "Remote check" --project alpha --body "x" > /dev/null
wait_state 0 landed 180
folded=0
while read -r _ new _; do
  case "$new" in 0000*) continue ;; esac
  rj=$(git --git-dir="$root/origin.git" show "$new:.mason/run.json" 2>/dev/null) || continue
  # The agent's own commit carries a run.json it wrote; only what MASON pushed has a run name.
  [ -n "$(printf '%s' "$rj" | jq -r '.run // empty')" ] || continue
  cmd=$(printf '%s' "$rj" | jq -r '.command')
  bld=$(printf '%s' "$rj" | jq -r '.build // empty')
  [ "$cmd" != "true" ] || fail "a separate build run was pushed (command is the build)"
  if [ "$bld" = "true" ] && [ "$cmd" = "sh checks.sh" ]; then folded=$((folded + 1)); fi
done < "$root/pushes.log"
[ "$folded" -ge 1 ] || fail "no pushed run.json has build and command together"

echo "== 2. remote off: the check builds on this Mac as its own step (the test step reuses that build)"
kill -9 "$daemon"; daemon=""
: > "$root/gh/requests.log"
start_daemon ""
m task add "Local check" --project alpha --body "x" > /dev/null
# The suite's command is red here (only the fake artifact makes it green), so the task ends
# failed; before that, run_check built on this Mac, and the test step then reused that build.
wait_state 1 failed 180
grep -q 'build already passed for this tree; reused.*task=1' "$root/masond.log" || fail "the local check did not build as a step of its own"
! grep -q 'head_sha=' "$root/gh/requests.log" || fail "a local check reached GitHub"
echo "s777 passed"
