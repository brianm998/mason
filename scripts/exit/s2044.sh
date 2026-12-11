#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2044 exit test: a split check runs the shards its node has no room for on GitHub (#2031). A real
# masond coordinator with a project whose `[remote_runs]` points at a fake GitHub on loopback, a
# paired node (a second real masond) with `max_jobs = 2` (room for one shard of the check), and a
# test step whose suite `sharded` has 4 shards. The task lands, and from the run's records:
#  1. the node ran a shard (`ran` lists `shard N node`) and GitHub was pushed a run for the others;
#  2. the answer names where each shard ran ("shard N on node ...", "shard N on GitHub").
set -euo pipefail
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2044.XXXXXX); daemon=""; gh=""; node=""
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  [ -n "$gh" ] && kill -9 "$gh" 2>/dev/null || true
  [ -n "$node" ] && kill -9 "$node" 2>/dev/null || true
  for hd in "$root"/d/h "$root"/nd/h; do target/debug/step-host-ctl reap "$hd" >/dev/null 2>&1 || true; done
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --workspace --bins
bin=$PWD/target/debug
owner=${USER:-owner}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
mn() { "$bin/mason" --data-dir "$root/nd" --config-dir "$root/nc" "$@"; }
jf() {  # FILTER: a python expression over the parsed document `j` on stdin
  python3 -I -c 'import json,sys; j=json.load(sys.stdin); print(eval(sys.argv[1]))' "$1"
}
jq_state() { sed -n 's/^  "state": "\(.*\)",$/\1/p'; }
fail() { echo "FAILED: $*" >&2; set +e; m task show 0 >&2 2>&1; m node list >&2 2>&1; cat "$root/ran" >&2; tail -30 "$root/masond.log" >&2; tail -30 "$root/node.log" >&2; m task show 0 --json >&2 2>&1; for f in "$root"/d/t/0/suites-r*/* "$root"/d/t/0/test-notes.txt; do echo "--- $f" >&2; head -c 3000 "$f" >&2; done 2>/dev/null; grep -E "shard|split|node" "$root/masond.log" >&2 2>/dev/null; find "$root/d/t" | head -40 >&2; cat "$root/pushes.log" >&2 2>/dev/null; exit 1; }
landed() {  # TASK
  local end=$((SECONDS + 240))
  until [ "$(m task show "$1" --json 2>/dev/null | jq_state)" = landed ]; do
    [ $SECONDS -lt $end ] || fail "task $1 did not land"
    sleep 0.2
  done
}
export MASON_NO_MDNS=1
unset MASON_NODE

echo "== setup: a repository, a fake GitHub with four shard artifacts, a coordinator and a node"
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
arts = []
for k in range(1, 5):
    z = zipfile.ZipFile(d + "/artifact-%d.zip" % (100 + k), "w")
    z.writestr("output.log", "1..1\nok 1 - shard %d on github\n" % k)
    z.writestr("result.json", '{"code": 0, "signal": 0, "build_s": 1, "run_s": 2}')
    z.close()
    arts.append({"id": 100 + k, "name": "mason-run-%d" % k, "size_in_bytes": 200, "expired": False})
json.dump(arts, open(d + "/artifacts-9001.json", "w"))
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
suites = ["sharded"]
on_red = "develop"
max_rounds = 1
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.sharded]
command = "sh all.sh"
shards = 4
shard_command = "sh shard.sh"
parser = "tap"
min_tests = 1
level = "unit"
TOML
# Each shard records where it ran (a node's runs have MASON_NODE set).
cat > "$root/repo/shard.sh" <<SH
if [ -n "\$MASON_NODE" ]; then echo "shard \$MASON_SHARD node" >> "$root/ran"; else echo "shard \$MASON_SHARD here" >> "$root/ran"; fi
echo 1..1
echo "ok 1 - shard \$MASON_SHARD"
SH
cp "$root/repo/shard.sh" "$root/repo/all.sh"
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
mode = "favor-remote"
TOML
export FAKE_GITHUB_TOKEN=recorded-test-token
printf '[node]\nserve = true\nport = 0\nbind = ["127.0.0.1"]\n' > "$root/nc/daemon.toml"
printf '[nodes]\n[nodes.default]\nmax_jobs = 2\nmin_disk_free_gb = 0\nmin_other_disk_free_gb = 0\n' > "$root/c/daemon.toml"
echo 0 > "$root/cpu"
MASON_NODE_ALLOW_UNSIGNED=1 MASON_CPU_FILE="$root/cpu" \
  MASON_NODE_TOOLCHAINS='{"rust":["1.96.0"],"xcode":[],"java":[]}' \
  "$bin/masond" --port 0 --data-dir "$root/nd" --config-dir "$root/nc" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/node.log" &
node=$!
MASON_NODE_POLL_MS=50 MASON_CPU_FILE="$root/cpu" \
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

echo "== a four-shard check on a node with room for one shard"
m task add "Sharded" --project scratch --body "x" >/dev/null
landed 0
grep -q '^shard [0-9] node$' "$root/ran" || fail "no shard ran on the node"
awk '$3 ~ /^refs\/heads\/mason\/run\// && $2 !~ /^0+$/ { n++ } END { exit !(n > 0) }' "$root/pushes.log" || fail "no run was pushed to GitHub for the shards the node had no room for"
# The answer names where each shard ran, in the run's records.
grep -rqE 'shard [0-9] on node ' "$root/d" || fail "the records do not name a shard that ran on the node"
grep -rqE 'shard [0-9] on GitHub' "$root/d" || fail "the records do not name a shard that ran on GitHub"
echo "s2044 passed"
