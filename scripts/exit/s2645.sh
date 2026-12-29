#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2645 exit test: a landing batch reports the canonical step it is in (#2657). A real masond with
# the scripted agent (fake-claude) and a repository whose lint tier and batch tier each wait on a
# gate file, so the batch can be watched while it is in each step:
#  1. `mason landing` and `GET /landing` (`mason landing --json`) show "step N of M: lint
#     (round 1)" while the lint suite is held, with the step id `lint`;
#  2. when it is let go the batch moves on to `suites`, in that order, with the steps that do
#     not apply (build, fast, ci) not counted;
#  3. when the suites are let go the task lands and `mason landing` prints `ended: landed`, and
#     the steps seen are a subsequence of the canonical order ending in ended.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2645.XXXXXX); daemon=""
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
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
fail() { echo "FAILED: $*" >&2; set +e; m task show 0 >&2 2>&1; m landing >&2 2>&1; tail -30 "$root/masond.log" >&2; exit 1; }
# The first batch's current step id, or ended:OUTCOME, or nothing.
stepid() {
  m landing --json 2>/dev/null | python3 -I -c '
import json, sys
j = json.load(sys.stdin)
b = [x for x in j.get("batches", []) if x.get("step") or x.get("ended")]
if b:
    x = b[0]
    print(x["step"]["id"] if x.get("step") else "ended:" + x["ended"])' 2>/dev/null || true
}
export MASON_NO_MDNS=1
unset MASON_NODE

echo "== setup: a repository whose lint and batch suites wait on gate files"
mkdir -p "$root/c/projects" "$root/gate"
touch "$root/gate/lint" "$root/gate/plain"
git init -q --bare -b main "$root/origin.git"
git clone -q "$root/origin.git" "$root/repo" 2>/dev/null
git -C "$root/repo" checkout -q -b main
mkdir -p "$root/repo/.mason"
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

[suite.plain]
command = "sh plain.sh"
parser = "tap"
min_tests = 1
level = "unit"

[suite.lintcheck]
command = "sh lintcheck.sh"
parser = "tap"
min_tests = 1
level = "unit"
TOML
cat > "$root/repo/.mason/landing.toml" <<'TOML'
mode = "direct"
window = "1s"
[[tier]]
name = "lint"
suites = ["lintcheck"]
[[tier]]
name = "batch"
suites = ["plain"]
TOML
for n in plain:plain lintcheck:lint; do
  printf 'while [ -f "%s/gate/%s" ]; do sleep 0.2; done\necho 1..1\necho "ok 1 - %s"\n' \
    "$root" "${n#*:}" "${n%%:*}" > "$root/repo/${n%%:*}.sh"
done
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
echo "{\"steps\": {\"develop\": [$step]}}" > "$root/script.json"
cat > "$root/c/projects/scratch.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "false"
claude_bin = "$bin/fake-claude"

[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML
echo 0 > "$root/cpu"
MASON_TEST_CONFIG="$(test_config cpu_file="$root/cpu")" \
  "$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || exit 1
m task add "Lands through the steps" --project scratch --body "x" >/dev/null

seen=""
note() { case " $seen " in *" $1 "*) ;; *) seen="$seen $1" ;; esac; }
wait_step() {  # STEP-ID SECONDS
  local end=$((SECONDS + $2)) s
  until [ "$(stepid)" = "$1" ]; do
    s=$(stepid); [ -z "$s" ] || note "$s"
    [ $SECONDS -lt $end ] || fail "the batch never showed the $1 step (last: $s)"
    sleep 0.1
  done
  note "$1"
}

echo "== 1. the batch is in lint, and both views say so"
wait_step lint 240
m landing | grep -Eq "step [0-9]+ of [0-9]+: lint \(round 1\), [0-9]+ min" || fail "mason landing has no lint step line"
# Skipped steps are not counted: forming, merging, lint, suites, promoting.
m landing | grep -q "step 3 of 5: lint" || fail "lint is not step 3 of 5"

echo "== 2. let lint go: the batch moves on to the suites"
rm -f "$root/gate/lint"
wait_step suites 240
m landing | grep -q "step 4 of 5: suites (round 1)" || fail "mason landing has no suites step line"

echo "== 3. let the suites go: the task lands and the batch ends landed"
rm -f "$root/gate/plain"
end=$((SECONDS + 240))
until [ "$(m task show 0 --json 2>/dev/null | jq_state)" = landed ]; do
  [ $SECONDS -lt $end ] || fail "task 0 did not land"
  s=$(stepid); [ -z "$s" ] || note "$s"
  sleep 0.1
done
end=$((SECONDS + 60))
until m landing | grep -q "ended: landed"; do
  [ $SECONDS -lt $end ] || fail "mason landing never printed ended: landed"
  sleep 0.2
done
[ "$(stepid)" = "ended:landed" ] || fail "GET /landing does not say ended landed"

echo "== the steps seen, in order:$seen"
python3 -I - "$seen" <<'PY'
import sys
order = ["forming", "merging", "lint", "build", "suites", "fast", "ci", "finding_cause",
         "waiting_ahead", "promoting", "post_land", "ended:landed"]
seen = sys.argv[1].split()
idx = [order.index(s) for s in seen]
assert idx == sorted(idx), "out of order: %s" % seen
assert "lint" in seen and "suites" in seen, seen
PY
echo "s2645 passed"
