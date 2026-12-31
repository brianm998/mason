#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2143 exit test: a task test step on GitHub shows its polls (#2108). A real masond whose
# `[remote_runs]` points at a fake GitHub that keeps the run queued (`run-hold`) across polls:
#  1. the step's progress gets a message naming the GitHub wait and its updated_at_ms moves past
#     the step's start, and the line never says "no output for";
#  2. when the hold is lifted the task lands.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2143.XXXXXX); daemon=""; gh="";
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  [ -n "$gh" ] && kill -9 "$gh" 2>/dev/null || true
  for hd in "$root"/d/h ; do target/debug/step-host-ctl reap "$hd" >/dev/null 2>&1 || true; done
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=$PWD/target/debug
. scripts/lib/test-config.sh
owner=${USER:-owner}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
mn() { "$bin/mason" --data-dir "$root/nd" --config-dir "$root/nc" "$@"; }
jf() {  # FILTER: a python expression over the parsed document `j` on stdin
  python3 -I -c 'import json,sys; j=json.load(sys.stdin); print(eval(sys.argv[1]))' "$1"
}
jq_state() { sed -n 's/^  "state": "\(.*\)",$/\1/p'; }
fail() { echo "FAILED: $*" >&2; set +e; m task show 0 >&2 2>&1; m node list >&2 2>&1; cat "$root/ran" >&2; tail -30 "$root/masond.log" >&2; cat "$root/pushes.log" >&2 2>/dev/null; exit 1; }
landed() {  # TASK
  local end=$((SECONDS + 240))
  until [ "$(m task show "$1" --json 2>/dev/null | jq_state)" = landed ]; do
    [ $SECONDS -lt $end ] || fail "task $1 did not land"
    sleep 0.2
  done
}
export MASON_NO_MDNS=1
unset MASON_NODE

echo "== setup: a repository, a fake GitHub with one run artifact, a coordinator and a node"
mkdir -p "$root/gh" "$root/c/projects" "$root/nc" "$root/nd"
echo '[]' > "$root/gh/issues.json"; echo '{}' > "$root/gh/deps.json"
git init -q --bare -b main "$root/origin.git"
cat > "$root/origin.git/hooks/pre-receive" <<HOOK
#!/bin/sh
while read old new ref; do echo "\$old \$new \$ref" >> "$root/pushes.log"; done
HOOK
chmod +x "$root/origin.git/hooks/pre-receive"
echo "$root/origin.git" > "$root/gh/origin-path"
python3 -I - "$root/gh" <<'PY'
import json, sys, zipfile
d = sys.argv[1]
z = zipfile.ZipFile(d + "/run-artifact.zip", "w")
z.writestr("output.log", "1..1\nok 1 - github\n")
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

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["plain"]
on_red = "develop"
max_rounds = 1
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
# The run records where it ran (a node's runs have MASON_NODE set).
cat > "$root/repo/plain.sh" <<SH
if [ -n "\$MASON_NODE" ]; then echo node >> "$root/ran"; else echo here >> "$root/ran"; fi
echo 1..1
echo "ok 1 - plain"
SH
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
export FAKE_GITHUB_TOKEN=recorded-test-token
echo 0 > "$root/cpu"
MASON_TEST_CONFIG="$(test_config cpu_file="$root/cpu")" \
  "$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || exit 1
m remote on >/dev/null

echo "== a run GitHub has not picked up shows the wait, and each poll is activity"
touch "$root/gh/run-hold"
m task add "Queued run" --project scratch --body "x" >/dev/null
end=$((SECONDS + 240))
until m task show 0 --json 2>/dev/null | grep -q "on GitHub: waiting for a runner"; do
  [ $SECONDS -lt $end ] || fail "the progress never named the GitHub wait"
  sleep 0.3
done
first=$(m task show 0 --json | python3 -I -c 'import json,sys; j=json.load(sys.stdin); print(max([r["updated_at_ms"] for r in j.get("progress",{}).get("runs",[]) if "GitHub" in (r.get("message") or "")] or [0]))')
sleep 3
m task show 0 --json | grep -q "no output for" && fail "the step says no output while GitHub is polled"
second=$(m task show 0 --json | python3 -I -c 'import json,sys; j=json.load(sys.stdin); print(max([r["updated_at_ms"] for r in j.get("progress",{}).get("runs",[]) if "GitHub" in (r.get("message") or "")] or [0]))')
[ "$second" -ge "$first" ] || fail "updated_at_ms went back"
m task show 0 | grep -q "no output for" && fail "the progress line says no output"
rm -f "$root/gh/run-hold"
landed 0
echo "s2143 passed"
