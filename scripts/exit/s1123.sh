#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1123 exit test: nodes only (#1150). Two real daemons on loopback: a coordinator with a
# project `scratch` that has no `[remote_runs]`, and a node. Then:
#  1. `mason remote status` shows scratch as "always runs here";
#  2. `mason remote mode remote --project scratch` is accepted, writes `[placement]` into the
#     registration file, and status shows scratch as nodes only, not "always runs here";
#  3. with the node paired and taking work, a task of scratch lands and its suite ran on the node
#     and nowhere else.
set -euo pipefail
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
. scripts/lib/e2e.sh
e2e_root s1123; root=$E2E_ROOT
e2e_on_exit() { for hd in "$root"/d/h "$root"/nd/h; do target/debug/step-host-ctl reap "$hd" >/dev/null 2>&1 || true; done; }
e2e_build --features mason-daemon/test-config --workspace --bins
bin=$PWD/target/debug
. scripts/lib/test-config.sh
owner=${USER:-owner}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
mn() { "$bin/mason" --data-dir "$root/nd" --config-dir "$root/nc" "$@"; }
jf() {  # FILTER: a python expression over the parsed document `j` on stdin
  python3 -I -c 'import json,sys; j=json.load(sys.stdin); print(eval(sys.argv[1]))' "$1"
}
jq_state() { sed -n 's/^  "state": "\(.*\)",$/\1/p'; }
fail() { echo "FAILED: $*" >&2; set +e; m task show 0 >&2 2>&1; m node list >&2 2>&1; tail -30 "$root/masond.log" >&2; tail -30 "$root/node.log" >&2; exit 1; }
export MASON_NO_MDNS=1

echo "== setup: a repository, a coordinator and a node"
mkdir -p "$root/c/projects" "$root/nc" "$root/nd"
e2e_repo "$root"
mkdir -p "$root/repo/.mason"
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
suites = ["checks"]
on_red = "develop"
max_rounds = 2
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.checks]
command = "sh checks.sh"
parser = "tap"
min_tests = 3
level = "unit"
uses = { compile = 1 }

TOML
# The suite records where each of its runs was.
cat > "$root/repo/checks.sh" <<SH
if [ -n "\$MASON_NODE" ]; then echo node >> "$root/ran"; else echo here >> "$root/ran"; fi
echo 1..3
echo "ok 1 - a"; echo "ok 2 - b"; echo "ok 3 - c"
SH
echo scratch > "$root/repo/README"
e2e_base "$root"

cat > "$root/agent.sh" <<'SH'
echo hello > "hello-$$.txt"
git add -A; git -c user.name=t -c user.email=t@t commit -qm "work"
SH
step='[{"sh": "sh '"$root"'/agent.sh"}, {"call": {"tool": "submit_change", "args": {"summary": "added hello.txt", "head": "$HEAD"}}}]'
cat > "$root/script.json" <<JSON
{"steps": {"develop": [$step, $step, $step]}}
JSON
cat > "$root/c/projects/scratch.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "false"
claude_bin = "$bin/fake-claude"

[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML
printf '[node]\nserve = true\nport = 0\nbind = ["127.0.0.1"]\n' > "$root/nc/daemon.toml"
# This test is about placement, not disk limits (unit tests cover those): the coordinator tells
# the node to ask for no free space, so the result does not depend on how full this host's disks
# are (#1246). No assertion is changed.
printf '[nodes.default]\nmin_disk_free_gb = 0\nmin_other_disk_free_gb = 0\n' > "$root/c/daemon.toml"

# The node is a development build, says it has Rust, and reads its CPU use from a file. Nothing
# else about this host decides whether the node takes the job: its memory pressure, swap and free
# disk are given too, because a busy machine refused the job and the task never landed (#4339).
echo 0 > "$root/cpu"
printf '1000\n' > "$root/disk"
E2E_DAEMON_LOG=$root/node.log MASON_NODE_ALLOW_UNSIGNED=1 MASON_TEST_CONFIG="$(test_config cpu_file="$root/cpu" disk_file="$root/disk")" \
  MASON_TEST_MEM_PRESSURE=1 MASON_TEST_SWAP_USED_MB=0 \
  MASON_NODE_TOOLCHAINS='{"rust":["1.96.0"],"xcode":[],"java":[]}' \
  e2e_daemon "$root/nd" "$root/nc" node
node=$E2E_DAEMON_PID
MASON_NODE_POLL_MS=50 MASON_TEST_CONFIG="$(test_config cpu_file="$root/cpu" disk_file="$root/disk")" \
  e2e_daemon "$root/d" "$root/c" scratch
daemon=$E2E_DAEMON_PID
node_up() { kill -0 "$node" || { cat "$root/node.log" >&2; exit 1; }; mn node status; }
wait_for 60 node_up
coord_up() { kill -0 "$daemon" || { cat "$root/masond.log" >&2; exit 1; }; m status; }
wait_for 60 coord_up

echo "== 1. no mode: it always runs here"
m remote status | grep 'scratch' | grep -q 'always runs here' || fail "scratch with no mode is not 'always runs here'"

echo "== 2. a mode of its own: nodes only"
m remote mode remote --project scratch >/dev/null || fail "the mode was refused"
grep -q '^\[placement\]' "$root/c/projects/scratch.toml" || fail "no [placement] in the registration file"
line=$(m remote status | grep '^  scratch')
case "$line" in
  *"remote (nodes only: no GitHub setup)"*) ;;
  *) fail "status does not show scratch as nodes only: $line" ;;
esac
case "$line" in *"always runs here"*) fail "still 'always runs here': $line" ;; esac
[ "$(m remote status --json | jf "[p for p in j['projects'] if p['project']=='scratch'][0]['nodes_only']")" = True ] || fail "status JSON does not say nodes_only"

echo "== 3. pair the node; the suite is placed on it"
code=$(mn node pair-code --json)
m node add --host "127.0.0.1:$(echo "$code" | jf "j['port']")" --fp "$(echo "$code" | jf "j['fingerprint']")" \
  --code "$(echo "$code" | jf "j['code']")" --name studio >/dev/null || fail "pairing"
mn node accept on >/dev/null || fail "accept on"
m node use on >/dev/null || fail "node use on"
m task add "On the node" --project scratch --body "x" >/dev/null
task_landed() { [ "$(m task show 0 --json 2>/dev/null | jq_state)" = landed ]; }
wait_for 240 task_landed || fail "the task did not land"
grep -q '^node$' "$root/ran" || fail "the suite did not run on the node"
grep -q '^here$' "$root/ran" && fail "the suite ran on the coordinator"
echo "s1123 passed"
