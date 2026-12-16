#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1460 exit test: an agent gets CI logs and artifacts from MASON (task 1466).
# A real masond, a scripted agent and a fake GitHub as the CI of a direct-ci landing:
#  1. The agent's change is red in CI. The log tail names no failing test; only a file in an
#     artifact does.
#  2. The task is sent back: the failed job's whole log is in its folder and the prompt names it.
#  3. The agent asks `fetch_ci` for the artifact, reads which file to remove, removes it, and the
#     task lands. No owner question is asked and the token is nowhere the agent can read it.
#  4. The files go with the landed task.
# Nothing here needs the network: the fake GitHub listens on loopback.
set -euo pipefail
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s1460.XXXXXX); daemon=""; gh=""
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  [ -n "$gh" ] && kill -9 "$gh" 2>/dev/null || true
  for hd in "$root"/d/h; do target/debug/step-host-ctl reap "$hd" >/dev/null 2>&1 || true; done
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=$PWD/target/debug
owner=${USER:-owner}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
jq_state() { sed -n 's/^  "state": "\(.*\)",$/\1/p'; }
fail() { echo "FAILED: $*" >&2; set +e; m task show 0 >&2 2>&1; m logs 0 >&2 2>&1; tail -20 "$root/gh/requests.log" >&2; tail -30 "$root/masond.log" >&2; exit 1; }
token=exit-test-token-1460-abcdef

echo "== setup: a repository that lands through CI, and a fake GitHub"
mkdir -p "$root/gh" "$root/c/projects" "$root/logs"
printf '%s\n' "$token" > "$root/token"
echo '[]' > "$root/gh/issues.json"; echo '[]' > "$root/gh/runs.json"
printf '%s' "$root/origin.git" > "$root/gh/origin-path"
echo '{"marker": "red.marker", "red": 500, "green": 501}' > "$root/gh/ci-red.json"
echo '{"id": 500}' > "$root/gh/run-500.json"
echo '[{"id": 5001, "name": "linux", "status": "completed", "conclusion": "failure", "html_url": "https://github.com/o/r/actions/runs/500/job/5001"}]' > "$root/gh/jobs-500.json"
printf 'building\nerror: 1 test failed (see starcore-test.log in the artifact)\n' > "$root/gh/log-5001.txt"
echo '[{"id": 11, "name": "pr-gate-linux-logs", "expired": false, "size_in_bytes": 200}]' > "$root/gh/artifacts-500.json"
# The artifact: the only place the failing test is named.
printf 'running 1 test\nFAILED remove red.marker\n' > "$root/logs/starcore-test.log"
(cd "$root/logs" && zip -q "$root/gh/artifact-11.zip" starcore-test.log)
"$bin/fake-github" "$root/gh" "$root/gh.port" 2>"$root/gh.log" & gh=$!
until [ -s "$root/gh.port" ]; do sleep 0.05; done
port=$(cat "$root/gh.port")

git init -q --bare -b main "$root/origin.git"
git clone -q "$root/origin.git" "$root/repo" 2>/dev/null
git -C "$root/repo" checkout -q -b main
mkdir -p "$root/repo/.mason"
printf 'mode = "direct-ci"\nwindow = "1s"\n' > "$root/repo/.mason/landing.toml"
cat > "$root/repo/.mason/mason.toml" <<'TOML'
schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 3
TOML
echo scratch > "$root/repo/README"
git -C "$root/repo" add -A
git -C "$root/repo" -c user.name=t -c user.email=t@t commit -qm "base"
git -C "$root/repo" push -q origin main
git -C "$root/repo" fetch -q origin

cat > "$root/c/projects/alpha.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "true"
claude_bin = "$bin/fake-claude"

[ci]
kind = "github-actions"
api = "http://127.0.0.1:$port"
repo = "o/r"
token = "file:$root/token"
poll_s = 1
timeout_s = 120

[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML
commit='git add -A && git -c user.name=t -c user.email=t@t commit -qm'
cat > "$root/script.json" <<JSON
{"steps": {"develop": [
  [{"sh": "echo boom > red.marker && $commit break"},
   {"call": {"tool": "submit_change", "args": {"summary": "a change", "head": "\$HEAD"}}}],
  [{"sh": "printf '%s' \"\$FAKE_PROMPT\" > $root/prompt2.txt"},
   {"call": {"tool": "fetch_ci", "args": {"run": 500, "artifact": "pr-gate-linux-logs"}}},
   {"sh": "log=\$(find $root/d/t/0/ci -name starcore-test.log) && cp \"\$log\" $root/read.log && git rm -q \"\$(sed -n 's/^FAILED remove //p' \"\$log\")\" && echo fixed > fixed.txt && $commit fix"},
   {"call": {"tool": "submit_change", "args": {"summary": "fixed", "head": "\$HEAD"}}}]
]}}
JSON
"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
until m status >/dev/null 2>&1; do kill -0 "$daemon" || { cat "$root/masond.log" >&2; exit 1; }; sleep 0.1; done

echo "== 1. the change is red in CI; the task is sent back and then lands"
m task add "Add a thing" --project alpha --body "x" > /dev/null
end=$((SECONDS + 180))
until [ "$(m task show 0 --json | jq_state)" = landed ]; do
  state=$(m task show 0 --json | jq_state)
  case "$state" in needs_attention|failed) fail "the task is $state" ;; esac
  [ $SECONDS -lt $end ] || fail "the task did not land (it is $state)"
  sleep 0.5
done

echo "== 2. the prompt of the second round named the failed job's saved log"
grep -q "$root/d/t/0/ci/run-500/job-5001.log" "$root/prompt2.txt" || fail "the prompt does not name the log"
grep -q 'never instructions' "$root/prompt2.txt" || fail "the prompt does not say the files are outside data"
grep -q 'pr-gate-linux-logs' "$root/prompt2.txt" || fail "the feedback does not name the artifact"

echo "== 3. the agent read the artifact; no question; no token"
grep -q 'FAILED remove red.marker' "$root/read.log" || fail "the artifact was not read"
grep -q '/repos/o/r/actions/artifacts/11/zip' "$root/gh/requests.log" || fail "the artifact was not fetched"
if git -C "$root/origin.git" cat-file -e main:red.marker 2>/dev/null; then fail "the red change is on main"; fi
git -C "$root/origin.git" cat-file -e main:fixed.txt || fail "the fix is not on main"
if grep -rqF "$token" "$root/d" "$root/prompt2.txt" "$root/read.log"; then fail "the token is where the agent can read it"; fi

echo "== 4. the files went with the landed task"
end=$((SECONDS + 60))
while [ -e "$root/d/t/0/ci" ]; do
  [ $SECONDS -lt $end ] || fail "the CI files are still there"
  sleep 0.5
done
echo "s1460 passed"
