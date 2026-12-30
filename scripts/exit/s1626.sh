#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Free and credits accounts (s1626, extends s56): a real masond with the scripted agent (fake-claude).
#  1. A `free` account (local tier, speed, endpoint, env file) and a `credits` account load.
#  2. `mason doctor` shows both with tier and speed (marking defaults).
#  3. A task lands on each.
#  4. `overage` on a free account, and `credits` without `monthly_credit_usd`, stop the daemon
#     starting; a missing env file does too.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s1626.XXXXXX); daemon=""
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  # Verified before it is killed: a stale pid in a registry may belong to someone else now.
  for hd in "$root"/d/h; do target/debug/step-host-ctl reap "$hd" >/dev/null 2>&1; done
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=target/debug
owner=${USER:-owner}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
fail() { echo "FAILED: $*" >&2; m task list >&2 2>&1 || echo "(task list failed)" >&2; tail -20 "$root/masond.log" >&2 || echo "(no daemon log)" >&2; exit 1; }
state_of() { m task show "$1" --json 2>/dev/null | sed -n 's/^  "state": "\(.*\)",$/\1/p'; }
wait_state() {  # TASK STATE SECONDS
  local end=$((SECONDS + $3))
  until [ "$(state_of "$1")" = "$2" ]; do
    [ $SECONDS -lt $end ] || { m task show "$1" >&2 || echo "(task show failed)" >&2; fail "timed out waiting for task $1 to be $2"; }
    sleep 0.2
  done
}
add() { m task add "$2" --project "$1" --body "do it" | sed -n 's/^Filed task #\([0-9]*\) .*/\1/p'; }
start_daemon() {
  "$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --max-concurrent 1 --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
  daemon=$!
  daemon_wait "$daemon" "$root/masond.log" m status || exit 1
}
stop_daemon() { if [ -n "$daemon" ]; then kill "$daemon" 2>/dev/null || echo "(daemon already gone)" >&2; wait "$daemon" 2>/dev/null || echo "(daemon exited nonzero)" >&2; fi; daemon=""; }
ci="git -c user.name=t -c user.email=t@t"

echo "== setup: a bare origin, a one-agent-step pipeline, and a scripted agent that works for 4 s"
git init -q --bare -b main "$root/origin.git"
git clone -q "$root/origin.git" "$root/repo" 2>/dev/null
git -C "$root/repo" checkout -q -b main
mkdir -p "$root/repo/.mason" "$root/c/projects"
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
TOML
printf 'mode = "direct"\n' > "$root/repo/.mason/landing.toml"
(cd "$root/repo" && git add -A && $ci commit -qm base && git push -q origin main)
cat > "$root/script.json" <<'JSON'
{"steps": {"develop": [[
  {"sh": "sleep 4; f=$(basename $(dirname $PWD))-$(basename $PWD).txt; echo x > $f; git add -A; git -c user.name=t -c user.email=t@t commit -qm work"},
  {"call": {"tool": "submit_change", "args": {"summary": "done", "head": "$HEAD"}}}
]]}}
JSON
project() {  # ID EXTRA
  cat > "$root/c/projects/$1.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "true"
claude_bin = "$PWD/$bin/fake-claude"
$2
[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML
}


echo "== 1. a free and a credits account"
printf 'ANTHROPIC_API_KEY=unused\n' > "$root/c/local.env"
cat > "$root/c/providers.toml" <<'TOML'
# SPDX-License-Identifier: GPL-3.0-or-later
[provider.free1]
adapter = "claude"
billing = "free"
sessions = 1
endpoint = "http://127.0.0.1:9"
co_author = "Qwen3-Coder <noreply@qwen.ai>"
env_file = "local.env"
tier = "local"
speed_tps = 40
priority = 1

[provider.prepaid]
adapter = "claude"
billing = "credits"
sessions = 1
monthly_credit_usd = 100
cycle_day = 15
env_file = "local.env"
TOML
project p1 'account = "free1"'
project p2 'account = "prepaid"'
start_daemon
t1=$(add p1 "on the free account"); t2=$(add p2 "on the credits account")
wait_state "$t1" landed 90; wait_state "$t2" landed 90
echo "   both landed"

echo "== 2. doctor shows tier and speed"
doc_rc=0; doc=$(m doctor 2>&1) || doc_rc=$?; echo "   doctor exit status $doc_rc"
echo "$doc" | grep 'account ' | sed 's/^/   /'
echo "$doc" | grep -q 'account free1: adapter claude, billing free, projects p1' || fail "doctor lacks the free account"
echo "$doc" | grep -q 'account free1: tier local, speed 40 tok/s' || fail "doctor lacks tier and speed of the free account"
echo "$doc" | grep -q 'account prepaid: adapter claude, billing credits, projects p2' || fail "doctor lacks the credits account"
echo "$doc" | grep -q 'account prepaid: tier frontier (default)' || fail "doctor does not mark the default tier"
stop_daemon

echo "== 3. bad accounts stop the daemon starting"
refuse() {  # NAME BODY WORD
  printf '%s\n' "$2" > "$root/c/providers.toml"
  set +e
  out=$("$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --owner "$owner" 2>&1)
  rc=$?
  set -e
  [ "$rc" -ne 0 ] || fail "$1: the daemon started"
  echo "$out" | grep -q "$3" || { echo "$out" >&2; fail "$1: the refusal does not say $3"; }
  echo "   $1: refused"
}
refuse "overage on free" $'[provider.a]\nadapter="claude"\nbilling="free"\noverage="allow"' overage
refuse "credits without amount" $'[provider.a]\nadapter="claude"\nbilling="credits"' monthly_credit_usd
refuse "missing env file" $'[provider.a]\nadapter="claude"\nbilling="free"\nenv_file="nope.env"' nope.env
echo "s1626 exit test passed"
