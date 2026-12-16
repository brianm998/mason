#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1778 exit test: a suite that rules GitHub out (#1993, `github = false`). A real masond with a
# project in favor-remote whose `[remote_runs]` points at a fake GitHub on loopback, a paired node
# (a second real masond), and a test step with two suites, `plain` and `keyed` (`github = false`).
# With `[nodes] prefer = "github"`:
#  1. the plain suite's run is pushed to GitHub (`mason/run/**`) and the keyed suite's is not; the
#     keyed suite ran on the node, and `mason task show` says "not on GitHub: the suite rules it out";
#  2. with the node stopped, the next task runs the keyed suite on this Mac and no run for it is
#     pushed to GitHub.
set -euo pipefail
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s1778.XXXXXX); daemon=""; gh=""; node=""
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
fail() { echo "FAILED: $*" >&2; set +e; m task show 0 >&2 2>&1; m task show 1 >&2 2>&1; m node list >&2 2>&1; cat "$root/ran" >&2; tail -30 "$root/masond.log" >&2; cat "$root/pushes.log" >&2 2>/dev/null; exit 1; }
landed() {  # TASK
  local end=$((SECONDS + 240))
  until [ "$(m task show "$1" --json 2>/dev/null | jq_state)" = landed ]; do
    [ $SECONDS -lt $end ] || fail "task $1 did not land"
    sleep 0.2
  done
}
suites_pushed() {  # FROM_LINE: the suites of the mason/run/** pushes after that line of pushes.log
  tail -n +$(($1 + 1)) "$root/pushes.log" | awk '$3 ~ /^refs\/heads\/mason\/run\// && $2 !~ /^0+$/ { print $2 }' | while read -r sha; do
    git --git-dir "$root/origin.git" show "$sha:.mason/run.json" | python3 -I -c 'import json,sys; print(json.load(sys.stdin)["suite"])'
  done | sort -u
}
export MASON_NO_MDNS=1
unset MASON_NODE

echo "== setup: a repository, a fake GitHub, a coordinator and a node"
mkdir -p "$root/gh" "$root/c/projects" "$root/nc" "$root/nd"
echo '[]' > "$root/gh/issues.json"; echo '{}' > "$root/gh/deps.json"
git init -q --bare -b main "$root/origin.git"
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

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["plain", "keyed"]
on_red = "develop"
max_rounds = 1
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.plain]
command = "sh plain.sh"
parser = "tap"
min_tests = 3
level = "unit"

[suite.keyed]
command = "sh keyed.sh"
parser = "tap"
min_tests = 3
level = "unit"
github = false
TOML
# Each suite records where each of its runs was (a node's runs have MASON_NODE set).
for s in plain keyed; do
cat > "$root/repo/$s.sh" <<SH
if [ -n "\$MASON_NODE" ]; then echo "$s node" >> "$root/ran"; else echo "$s here" >> "$root/ran"; fi
echo 1..3
echo "ok 1 - a"
echo "ok 2 - b"
echo "ok 3 - c"
SH
done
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
printf '[nodes]\nprefer = "github"\n[nodes.default]\nmax_jobs = 4\nmin_disk_free_gb = 0\nmin_other_disk_free_gb = 0\n' > "$root/c/daemon.toml"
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

echo "== 1. plain goes to GitHub, keyed to the node"
m task add "Both suites" --project scratch --body "x" >/dev/null
landed 0
suites_pushed 0 | grep -qx plain || fail "no run of plain reached GitHub"
if suites_pushed 0 | grep -qx keyed; then fail "a run of keyed reached GitHub"; fi
grep -q '^keyed node$' "$root/ran" || fail "keyed did not run on the node"
m task show 0 | grep -q 'suite keyed: .*not on GitHub: the suite rules it out' || fail "task show does not say why keyed is not on GitHub"

echo "== 2. with the node stopped, keyed runs here and no GitHub run is made for it"
kill -9 "$node"; wait "$node" 2>/dev/null || true; node=""
end=$((SECONDS + 120))
until m node list --json 2>/dev/null | jf "not any(n.get('usable') for n in j['nodes'])" | grep True >/dev/null; do
  [ $SECONDS -lt $end ] || fail "the coordinator still thinks the node is usable"
  sleep 0.2
done
before=$(wc -l < "$root/pushes.log")
m task add "Node gone" --project scratch --body "y" >/dev/null
landed 1
grep -q '^keyed here$' "$root/ran" || fail "keyed did not run here"
if suites_pushed "$before" | grep -qx keyed; then fail "a run of keyed reached GitHub with the node gone"; fi
m task show 1 | grep -q 'suite keyed: on this Mac: not on GitHub: the suite rules it out' || fail "task show does not say keyed stayed here"
echo "s1778 passed"
