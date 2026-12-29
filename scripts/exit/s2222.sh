#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2222 exit test: a landing batch waiting on GitHub does not look stalled (#2183). A real masond
# whose `[remote_runs]` points at a fake GitHub that keeps a run in progress at step 4 of 7 while
# the text in `run-running` is part of its branch, `[stall] after = "60s"`:
#  1. round 1 of the batch's suite is out on GitHub: the task's record says what the run does;
#  2. while that run stays out past `[stall] after`, each answered poll refreshes the record and
#     no `stalled` alert is raised;
#  3. develop moves and the run finishes: the batch folds the move in, checked by lint and build
#     only (#2583, the suites are owed), and the task lands with develop's move in.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2222.XXXXXX); daemon=""; gh=""
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  [ -n "$gh" ] && kill -9 "$gh" 2>/dev/null || true
  for hd in "$root"/d/h; do target/debug/step-host-ctl reap "$hd" >/dev/null 2>&1 || true; done
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=$PWD/target/debug
. scripts/lib/test-config.sh
owner=${USER:-owner}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
jq_state() { sed -n 's/^  "state": "\(.*\)",$/\1/p'; }
fail() { echo "FAILED: $*" >&2; set +e; m task show 0 >&2 2>&1; m landing >&2 2>&1; m alerts --all >&2 2>&1; tail -20 "$root/gh/requests.log" >&2 2>/dev/null; tail -30 "$root/masond.log" >&2; cat "$root/pushes.log" >&2 2>/dev/null; exit 1; }
# The batch's line on task 0's record: "MESSAGE<TAB>ALIVE_MS". An answered poll leaves
# updated_at_ms alone and widens stale_after_ms by the time since (#2611), so their sum moves.
rec() {
  m task show 0 --json 2>/dev/null | python3 -I -c '
import json, sys
j = json.load(sys.stdin)
r = [x for x in j.get("progress", {}).get("runs", []) if (x.get("message") or "").startswith("batch:")]
print(r[-1]["message"] + "\t" + str(r[-1]["updated_at_ms"] + r[-1]["stale_after_ms"]) if r else "\t0")' 2>/dev/null || printf '\t0\n'
}
landed() {  # TASK
  local end=$((SECONDS + 240))
  until [ "$(m task show "$1" --json 2>/dev/null | jq_state)" = landed ]; do
    [ $SECONDS -lt $end ] || fail "task $1 did not land"
    sleep 0.2
  done
}
export MASON_NO_MDNS=1
unset MASON_NODE

echo "== setup: a repository whose batch suite runs on a fake GitHub"
mkdir -p "$root/gh" "$root/c/projects"
echo '[]' > "$root/gh/issues.json"; echo '{}' > "$root/gh/deps.json"
git init -q --bare -b main "$root/origin.git"
cat > "$root/origin.git/hooks/pre-receive" <<HOOK
#!/bin/sh
while read old new ref; do echo "\$old \$new \$ref" >> "$root/pushes.log"; done
HOOK
chmod +x "$root/origin.git/hooks/pre-receive"
echo "$root/origin.git" > "$root/gh/origin-path"
python3 -I - "$root/gh" <<'PY'
import shutil, sys, zipfile
d = sys.argv[1]
z = zipfile.ZipFile(d + "/run-artifact.zip", "w")
z.writestr("output.log", "1..1\nok 1 - plain\n")
z.writestr("result.json", '{"code": 0, "signal": 0, "build_s": 1, "run_s": 2}')
z.close()
# The same bytes under a second name, so each commit's run gets its own id.
shutil.copy(d + "/run-artifact.zip", d + "/run-artifact-red.zip")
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

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.plain]
command = "sh plain.sh"
parser = "tap"
min_tests = 1
level = "unit"
TOML
printf 'window = "1s"\n[[tier]]\nname = "batch"\nsuites = ["plain"]\n' > "$root/repo/.mason/landing.toml"
printf 'echo 1..1\necho "ok 1 - plain"\n' > "$root/repo/plain.sh"
echo scratch > "$root/repo/README"
git -C "$root/repo" add -A
git -C "$root/repo" -c user.name=t -c user.email=t@t commit -qm "base"
git -C "$root/repo" push -q origin main
git -C "$root/repo" fetch -q origin
: > "$root/pushes.log"

cat > "$root/agent.sh" <<'SH'
echo hello > "hello-$$.txt"
git add -A; git -c user.name=t -c user.email=t@t commit -qm "work"
SH
step='[{"sh": "sh '"$root"'/agent.sh"}, {"call": {"tool": "submit_change", "args": {"summary": "added hello.txt", "head": "$HEAD"}}}]'
cat > "$root/script.json" <<JSON
{"steps": {"develop": [$step, $step]}}
JSON
cat > "$root/c/projects/scratch.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "false"
claude_bin = "$bin/fake-claude"

[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"

[remote_runs]
kind = "github-actions"
api = "http://127.0.0.1:$port"
repo = "o/r"
token = "env:FAKE_GITHUB_TOKEN"

[placement]
mode = "remote"
TOML
printf '[stall]\nafter = "60s"\n' > "$root/c/notify.toml"
export FAKE_GITHUB_TOKEN=recorded-test-token
echo 0 > "$root/cpu"
MASON_TEST_CONFIG="$(test_config cpu_file="$root/cpu")" \
  "$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || exit 1
m remote on >/dev/null

echo "== 1. round 1 is out on GitHub and the task says what it is doing"
echo "-u-plain" > "$root/gh/run-running"
m task add "Lands through a fold" --project scratch --body "x" >/dev/null
end=$((SECONDS + 240))
until [ "$(rec | cut -f1)" = "batch: plain on GitHub: step 4 of 7 (cargo test)" ]; do
  [ $SECONDS -lt $end ] || fail "round 1's run never showed on the task"
  sleep 0.3
done

echo "== 2. each answered poll refreshes the record, and no stalled alert past [stall] after"
start=$SECONDS; last=$(rec | cut -f2); fresh=0
until [ $((SECONDS - start)) -ge 80 ] && [ "$fresh" -ge 2 ]; do
  [ $((SECONDS - start)) -lt 300 ] || fail "the run's polls stopped refreshing the record ($fresh)"
  if m alerts --all | grep -q "stopped moving"; then fail "a stalled alert was raised while GitHub answered"; fi
  now=$(rec | cut -f2)
  if [ "$now" -gt "$last" ]; then fresh=$((fresh + 1)); last=$now; fi
  sleep 1
done
[ "$(rec | cut -f1)" = "batch: plain on GitHub: step 4 of 7 (cargo test)" ] || fail "the record stopped saying what the run does"

echo "== 3. develop moves, the run finishes and the task lands with develop's move"
git clone -q "$root/origin.git" "$root/pusher" 2>/dev/null
echo o > "$root/pusher/other.txt"
git -C "$root/pusher" add -A
git -C "$root/pusher" -c user.name=t -c user.email=t@t commit -qm "develop moves"
git -C "$root/pusher" push -q origin HEAD:main
rm -f "$root/gh/run-running"
landed 0
git -C "$root/origin.git" cat-file -e main:other.txt || fail "develop's move is not on main"
m alerts --all | grep -q "stopped moving" && fail "a stalled alert was raised"
echo "s2222 passed"
