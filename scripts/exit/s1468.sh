#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1468 exit test: what a suite needs, and where a node red is checked at the base. Two real
# daemons on loopback: a coordinator with a project `scratch` (mode favor-remote, nodes only)
# and a node that has no MASON_S1468_SDK. Then:
#  1. `mason node doctor` on the node names the missing need `env:MASON_S1468_SDK`;
#  2. a task lands with the suite `kotlin-build`, which declares that need, run on this Mac and
#     never on the node, while the suite `unit`, which needs nothing, runs on the node;
#  3. `unit` turned red on the node alone: its base check is run on the node and finds it red
#     there too; the task lands, is not told its change broke it, and a fix task is filed.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s1468.XXXXXX); daemon=""; node=""
e2e_env "$root"
cleanup() {
  # Waited for quietly: the shell's "Killed: 9" notices would follow the FAILED line.
  { [ -n "$daemon" ] && kill -9 "$daemon" && wait "$daemon"; } 2>/dev/null || true
  { [ -n "$node" ] && kill -9 "$node" && wait "$node"; } 2>/dev/null || true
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
# The harness keeps only the end of a script's output, so the check that failed is said again last,
# after the fix task's text (stage s4200).
fail() {
  echo "FAILED: $*" >&2
  set +e
  m task show 0 >&2 2>&1; m task show 1 >&2 2>&1; m node list >&2 2>&1; cat "$root/ran" >&2
  tail -40 "$root/masond.log" >&2; tail -20 "$root/node.log" >&2
  if [ -f "$root/fix.txt" ]; then echo "--- the fix task ($root/fix.txt):" >&2; cat "$root/fix.txt" >&2; fi
  echo "FAILED: $*" >&2
  exit 1
}
landed() {  # TASK
  local end=$((SECONDS + 240))
  until [ "$(m task show "$1" --json 2>/dev/null | jq_state)" = landed ]; do
    [ $SECONDS -lt $end ] || fail "task $1 did not land"
    sleep 0.2
  done
}
export MASON_NO_MDNS=1
# A test daemon must not load this user's Keychain keys into their SSH agent.
export MASON_SSH_ADD=/usr/bin/true
# The suites below tell a node's run by this: one inherited from a node running this script
# would make the coordinator's runs look like the node's.
unset MASON_NODE

echo "== setup: a repository, a coordinator and a node"
mkdir -p "$root/c/projects" "$root/nc" "$root/nd"
git init -q --bare -b main "$root/origin.git"
git clone -q "$root/origin.git" "$root/repo" 2>/dev/null
git -C "$root/repo" checkout -q -b main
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
suites = ["kotlin-build", "unit"]
on_red = "develop"
max_rounds = 1
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.kotlin-build]
command = "sh kotlin.sh"
parser = "tap"
level = "unit"
needs = ["env:MASON_S1468_SDK"]

[suite.unit]
command = "sh unit.sh"
parser = "regex"
pass_regex = "^test (\\S+) \\.\\.\\. ok$"
fail_regex = "^test (\\S+) \\.\\.\\. FAILED$"
level = "unit"

TOML
# Each suite records where each of its runs was.
cat > "$root/repo/kotlin.sh" <<SH
if [ -n "\$MASON_NODE" ]; then echo "kotlin node" >> "$root/ran"; else echo "kotlin here" >> "$root/ran"; fi
echo 1..1
echo "ok 1 - built"
SH
cat > "$root/repo/unit.sh" <<SH
if [ -n "\$MASON_NODE" ]; then echo "unit node" >> "$root/ran"; else echo "unit here" >> "$root/ran"; fi
echo "test works_everywhere ... ok"
if [ -n "\$MASON_NODE" ] && [ -f "$root/node-red" ]; then
  echo "test needs_the_port ... FAILED"; exit 1
fi
echo "test needs_the_port ... ok"
SH
echo scratch > "$root/repo/README"
git -C "$root/repo" add -A
git -C "$root/repo" -c user.name=t -c user.email=t@t commit -qm "base"
git -C "$root/repo" push -q origin main
git -C "$root/repo" fetch -q origin

cat > "$root/agent.sh" <<'SH'
echo hello > "hello-$$.txt"
git add -A; git -c user.name=t -c user.email=t@t commit -qm "work"
SH
step='[{"sh": "sh '"$root"'/agent.sh"}, {"call": {"tool": "submit_change", "args": {"summary": "added hello.txt", "head": "$HEAD"}}}]'
cat > "$root/script.json" <<JSON
{"steps": {"develop": [$step, $step, $step, $step]}}
JSON
cat > "$root/c/projects/scratch.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "false"
claude_bin = "$bin/fake-claude"

[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"

[placement]
mode = "favor-remote"
TOML
printf '[node]\nserve = true\nport = 0\nbind = ["127.0.0.1"]\n' > "$root/nc/daemon.toml"
# Placement is what is tested, not disk limits (#1246).
printf '[nodes.default]\nmax_jobs = 4\nmin_disk_free_gb = 0\nmin_other_disk_free_gb = 0\n' > "$root/c/daemon.toml"

# The node is a development build, says it has Rust, reads its CPU use from a file, and has no
# MASON_S1468_SDK.
echo 0 > "$root/cpu"
env -u MASON_S1468_SDK MASON_NODE_ALLOW_UNSIGNED=1 MASON_TEST_CONFIG="$(test_config cpu_file="$root/cpu")" \
  MASON_NODE_TOOLCHAINS='{"rust":["1.96.0"],"xcode":[],"java":[]}' \
  "$bin/masond" --port 0 --data-dir "$root/nd" --config-dir "$root/nc" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/node.log" &
node=$!
MASON_NODE_POLL_MS=50 MASON_TEST_CONFIG="$(test_config cpu_file="$root/cpu")" \
  "$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || exit 1
daemon_wait "$node" "$root/node.log" mn node status || exit 1

code=$(mn node pair-code --json)
m node add --host "127.0.0.1:$(echo "$code" | jf "j['port']")" --fp "$(echo "$code" | jf "j['fingerprint']")" \
  --code "$(echo "$code" | jf "j['code']")" --name studio >/dev/null || fail "pairing"
mn node accept on >/dev/null || fail "accept on"
m node use on >/dev/null || fail "node use on"

echo "== 1. the node's doctor names the missing need"
end=$((SECONDS + 120))
until { mn node doctor 2>/dev/null || true; } | grep 'missing need env:MASON_S1468_SDK' >/dev/null; do
  [ $SECONDS -lt $end ] || { mn node doctor >&2; fail "the doctor does not name the need"; }
  sleep 0.2
done

echo "== 2. kotlin-build runs on this Mac, unit on the node"
# In favor-remote a suite runs here while no node is known to take it: wait until the
# coordinator has polled the node since it was switched on.
end=$((SECONDS + 120))
until m node list --json 2>/dev/null | jf "any(n.get('usable') and (n.get('needs') or {}).get('env:MASON_S1468_SDK') is False for n in j['nodes'])" | grep True >/dev/null; do
  [ $SECONDS -lt $end ] || fail "the coordinator never saw the node accepting"
  sleep 0.2
done
m task add "Needs the SDK" --project scratch --body "x" >/dev/null
landed 0
grep -q '^kotlin here$' "$root/ran" || fail "kotlin-build did not run here"
grep -q '^kotlin node$' "$root/ran" && fail "kotlin-build ran on a node without its need"
grep -q '^unit node$' "$root/ran" || fail "unit did not run on the node"

echo "== 3. a red of the node alone is checked at the base on the node"
touch "$root/node-red"
m task add "Red on the node" --project scratch --body "y" >/dev/null
landed 1
m task show 2 > "$root/fix.txt" 2>&1 || fail "no fix task was filed"
grep -q 'needs_the_port' "$root/fix.txt" || fail "the fix task is not for the node's red"
m task show 1 > "$root/task.txt" 2>&1 || fail "cannot show task 1"
grep -q 'unit: excused, also failing at the merge base (.*needs_the_port' "$root/task.txt" ||
  fail "the task was not excused for a red also at the base"
# `needs_the_port` is red only on the node, so the excuse above can only come from a base run
# there. No run of `unit`, at the base or not, was on this Mac. (The fix task's `where` line says
# "on node studio" too, once its test step has started: that says nothing about the base check.)
grep -q '^unit here$' "$root/ran" && fail "unit ran on this Mac"
echo "s1468 passed"
