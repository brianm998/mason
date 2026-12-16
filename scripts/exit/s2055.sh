#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2055 exit test: placement by measured run time (#2029). A real masond coordinator with a
# project whose `[remote_runs]` points at a fake GitHub on loopback, and a paired node (a second
# real masond) with room. The suite `plain` has a slow history on the node (28 min against 3 min
# on GitHub):
#  1. its task lands with the run on GitHub, and the placement says why ("waiting for GitHub");
#  2. with the history removed the next task's run goes to the node.
set -euo pipefail
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2055.XXXXXX); daemon=""; gh=""; node=""
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  [ -n "$gh" ] && kill -9 "$gh" 2>/dev/null || true
  [ -n "$node" ] && kill -9 "$node" 2>/dev/null || true
  for hd in "$root"/d/h "$root"/nd/h; do target/debug/step-host-ctl reap "$hd" >/dev/null 2>&1 || true; done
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
printf '[node]\nserve = true\nport = 0\nbind = ["127.0.0.1"]\n' > "$root/nc/daemon.toml"
printf '[nodes]\n[nodes.default]\nmax_jobs = 2\nmin_disk_free_gb = 0\nmin_other_disk_free_gb = 0\n' > "$root/c/daemon.toml"
echo 0 > "$root/cpu"
MASON_NODE_ALLOW_UNSIGNED=1 MASON_TEST_CONFIG="$(test_config cpu_file="$root/cpu")" \
  MASON_NODE_TOOLCHAINS='{"rust":["1.96.0"],"xcode":[],"java":[]}' \
  "$bin/masond" --port 0 --data-dir "$root/nd" --config-dir "$root/nc" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/node.log" &
node=$!
MASON_NODE_POLL_MS=50 MASON_TEST_CONFIG="$(test_config cpu_file="$root/cpu")" \
  "$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
until m status >/dev/null 2>&1; do kill -0 "$daemon" || { cat "$root/masond.log" >&2; exit 1; }; sleep 0.1; done
until mn node status >/dev/null 2>&1; do kill -0 "$node" || { cat "$root/node.log" >&2; exit 1; }; sleep 0.1; done
code=$(mn node pair-code --json)
m node add --host "127.0.0.1:$(echo "$code" | jf "j['port']")" --fp "$(echo "$code" | jf "j['fingerprint']")" \
  --code "$(echo "$code" | jf "j['code']")" --name studio >/dev/null || fail "pairing"
mn node accept on >/dev/null || fail "accept on"
m node use on >/dev/null || fail "node use on"
m remote on >/dev/null
end=$((SECONDS + 120))
until m node list --json 2>/dev/null | jf "any(n.get('usable') for n in j['nodes'])" | grep True >/dev/null; do
  [ $SECONDS -lt $end ] || fail "the coordinator never saw the node usable"
  sleep 0.2
done

nid=$(m node list --json | jf "j['nodes'][0]['nid']")
db="$root/d/store.db"
history() {  # HOST MS COUNT
  python3 -I - "$db" "$1" "$2" "$3" <<'PY'
import sqlite3, sys, time
db, host, ms, n = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
c = sqlite3.connect(db, timeout=30)
now = int(time.time() * 1000)
for k in range(n):
    c.execute("INSERT INTO placement_times(project, suite, host, ms, wait_ms, hit, at_ms) VALUES ('scratch','plain',?,?,0,0,?)", (host, ms, now - k * 1000))
c.commit()
PY
}

echo "== a suite that takes 28 min on the node and 3 min on GitHub waits for GitHub"
history "$nid" 1680000 10
history github 180000 3
m task add "Slow node" --project scratch --body "x" >/dev/null
landed 0
! grep -q '^node$' "$root/ran" 2>/dev/null || fail "the run went to the node although its history is slow"
m task show 0 --json | grep -q "waiting for GitHub" || fail "the placement does not say it waited for GitHub"
awk '$3 ~ /^refs\/heads\/mason\/run\// && $2 !~ /^0+$/ { n++ } END { exit !(n > 0) }' "$root/pushes.log" || fail "no run was pushed to GitHub"

echo "== with the history removed the next run goes to the node"
python3 -I - "$db" <<'PY'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1], timeout=30)
c.execute("DELETE FROM placement_times")
c.commit()
PY
m task add "Fresh node" --project scratch --body "x" >/dev/null
landed 1
grep -q '^node$' "$root/ran" || fail "the run did not go to the node with no history"
echo "s2055 passed"
