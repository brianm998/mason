#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1795 exit test: a node prepares its build directories before every job (decision 1785). Two real
# daemons on loopback (a coordinator with a project `scratch` and a node whose HOME is a scratch
# directory, one job slot). Task 0 makes the slot; then the slot's target/debug/deps is planted with
# three stale `.rcgu.o` sets of one crate and the cache directory the job's command names with
# more than 8 MB of `deps` listing (the hard bound, amended 2026-12-15). Task 1 runs a job with `--target-dir
# "$HOME/.cache/mason-target/$(basename "$PWD")"`. Then:
#  1. only the newest object set remains in the slot, and the .rlib is untouched;
#  2. the cache directory was renamed aside and is gone after the background removal;
#  3. the node's log says so, and `mason node status` lists each directory's deps size;
#  4. the job ran to its end (the task landed).
set -euo pipefail
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s1795.XXXXXX); daemon=""; node=""
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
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
fail() { echo "FAILED: $*" >&2; set +e; m task show 0 >&2 2>&1; m task show 1 >&2 2>&1; m node list >&2 2>&1; cat "$root/ran" >&2; tail -40 "$root/masond.log" >&2; tail -20 "$root/node.log" >&2; exit 1; }
landed() {  # TASK
  local end=$((SECONDS + 240))
  until [ "$(m task show "$1" --json 2>/dev/null | jq_state)" = landed ]; do
    [ $SECONDS -lt $end ] || fail "task $1 did not land"
    sleep 0.2
  done
}
export MASON_NO_MDNS=1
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
suites = ["unit"]
on_red = "develop"
max_rounds = 1
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.unit]
command = "sh unit.sh --target-dir \"$HOME/.cache/mason-target/$(basename \"$PWD\")\""
parser = "regex"
pass_regex = "^test (\\S+) \\.\\.\\. ok$"
fail_regex = "^test (\\S+) \\.\\.\\. FAILED$"
level = "unit"

TOML
cat > "$root/repo/unit.sh" <<'SH'
echo "test runs_to_its_end ... ok"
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
printf '[node]\nserve = true\nport = 0\nbind = ["127.0.0.1"]\n\n[nodes.default]\nmax_jobs = 1\nmin_disk_free_gb = 0\nmin_other_disk_free_gb = 0\n' > "$root/nc/daemon.toml"
# Placement is what is tested, not disk limits (#1246).
# One job slot: a second job takes a slot never made before a used one, and the script plants stale
# object sets in slot 1 only.
printf '[nodes.default]\nmax_jobs = 1\nmin_disk_free_gb = 0\nmin_other_disk_free_gb = 0\n' > "$root/c/daemon.toml"

# The node is a development build, says it has Rust, reads its CPU use from a file, and has no
# MASON_S1795_X.
echo 0 > "$root/cpu"
mkdir -p "$root/home"
env -u MASON_S1795_X HOME="$root/home" MASON_NODE_ALLOW_UNSIGNED=1 MASON_TEST_CONFIG="$(test_config cpu_file="$root/cpu")" \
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
end=$((SECONDS + 120))
until m node list --json 2>/dev/null | jf "any(n.get('usable') for n in j['nodes'])" | grep True >/dev/null; do
  [ $SECONDS -lt $end ] || fail "the coordinator never saw the node accepting"
  sleep 0.2
done

echo "== task 0 makes the slot"
m task add "First" --project scratch --body "x" >/dev/null
landed 0
slot=$(ls -d "$root"/nd/node/work/*/scratch/scratch-slot-1)
[ -d "$slot/.git" ] || [ -f "$slot/.git" ] || fail "no slot was made"

echo "== plant stale object sets and an oversized cache directory"
cache="$root/home/.cache/mason-target/scratch-slot-1"
python3 -I - "$slot" "$cache" <<'PY'
import os, sys, time
slot, cache = sys.argv[1], sys.argv[2]
deps = os.path.join(slot, "target/debug/deps")
os.makedirs(deps, exist_ok=True)
now = time.time()
for h, age in (("aaa", 5), ("bbb", 4), ("ccc", 3)):
    for n in range(3):
        p = os.path.join(deps, f"foo-{h}.foo{n}.rcgu.o")
        open(p, "w").close()
        os.utime(p, (now - age * 3600, now - age * 3600))
open(os.path.join(deps, "libfoo-aaa.rlib"), "w").close()
big = os.path.join(cache, "debug/deps")
os.makedirs(big, exist_ok=True)
for n in range(300000):
    os.close(os.open(os.path.join(big, f"crate{n:06d}-0123456789abcdef.rcgu.o"), os.O_CREAT | os.O_WRONLY))
print(os.stat(big).st_size)
PY
size=$(python3 -I -c 'import os,sys; print(os.stat(sys.argv[1]).st_size)' "$cache/debug/deps")
[ "$size" -gt 8388608 ] || fail "the planted cache deps is only $size bytes on this file system; plant more entries"

echo "== task 1 runs a job that names the cache directory"
m task add "Second" --project scratch --body "y" >/dev/null
landed 1

echo "== 1. only the newest object set remains in the slot"
deps="$slot/target/debug/deps"
[ "$(ls "$deps" | grep -c '^foo-ccc')" = 3 ] || fail "the newest set is not whole"
ls "$deps" | grep -q '^foo-aaa.*rcgu' && fail "an old set is left"
ls "$deps" | grep -q '^foo-bbb' && fail "an older set is left"
[ -e "$deps/libfoo-aaa.rlib" ] || fail "the rlib was touched"

echo "== 2. the cache directory was renamed aside and is removed"
[ -e "$cache" ] && fail "the oversized cache directory is still there"
# The removal runs at background priority and there are 300000 files: minutes on a loaded runner.
end=$((SECONDS + 600))
while ls -d "$root"/home/.cache/mason-target/.removing-* >/dev/null 2>&1; do
  [ $SECONDS -lt $end ] || fail "the renamed directory was not removed"
  sleep 0.5
done

echo "== 3. the job's output says so, and the node status lists the sizes"
# The job's own directory (with prepare.log, the text the coordinator shows) is deleted once the
# coordinator has collected the job, so the node's log is what is left to read.
grep -q 'renamed to' "$root/node.log" || fail "the rename is not in the node's log"
grep -q 'pruned 6 stale object files' "$root/node.log" || fail "the pruning is not in the node's log"
mn node status --json | jf "len(j['build_dirs'][0]['dirs']) >= 1 and 'deps_bytes' in j['build_dirs'][0]['dirs'][0]" | grep -q True || fail "the status lists no deps size"
mn node status | grep -q '^build dir scratch-slot-1 ' || fail "mason node status prints no build directory"

echo "== 4. the job ran to its end"
m task show 1 --json | jq_state | grep -q landed || fail "task 1 did not land"
echo "s1795 passed"
