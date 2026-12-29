#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1495 exit test (decision 1485): an agent waiting on its own queued build is not silent. A
# real masond with the scripted agent (fake-claude), one LLM session and one compile slot held
# from outside: the agent queues a `mason run` behind it and goes quiet. The task is neither
# alerted nor restarted, a second task runs on the freed session and lands meanwhile, and the
# first finishes once the slot is free.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s1495.XXXXXX); daemon=""
e2e_env "$root"
holder=""
stop_daemon() {
  if [ -n "$daemon" ]; then kill -9 "$daemon" 2>/dev/null || true; wait "$daemon" 2>/dev/null || true; fi
  daemon=""
}
kill_hosts() {
  if [ -d "$root/d/h" ]; then
    target/debug/step-host-ctl reap "$root/d/h" >/dev/null 2>&1 || echo "note: host reap reported an error" >&2
  fi
}
cleanup() { touch "$root/release" 2>/dev/null || true; stop_daemon; kill_hosts; rm -rf "$root" 2>/dev/null || { sleep 1; rm -rf "$root"; }; }
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=target/debug
owner=${USER:-owner}
cdir="$root/c"; mkdir -p "$cdir/projects"
cat > "$cdir/resources.toml" <<'TOML'
[llm]
claude = 1
[machine]
compile = 1
[cpu]
compile_cpu_max = 100
compile_settle_s = 0
syspolicyd_max_pct = 0
thermal_min_pct = 0
thermal_max_c = 0
[disk]
floor_gb = 0
stall_ms = 0
TOML
unset MASON_TASK CLAUDECODE
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$cdir" "$@"; }
pyget() { python3 -I -c 'import json,sys; v=json.load(sys.stdin)
for k in sys.argv[1].split("."):
    v = (v[int(k)] if int(k) < len(v) else None) if isinstance(v, list) else v.get(k) if isinstance(v, dict) else None
print("" if v is None else (json.dumps(v) if isinstance(v,(dict,list,bool)) else v))' "$1"; }
die() { echo "$1" >&2; tail -20 "$root/masond.log" >&2; exit 1; }
wait_state() {  # TASK STATE SECONDS
  local end=$((SECONDS + $3))
  until [ "$(m task show "$1" --json 2>/dev/null | pyget state)" = "$2" ]; do
    [ $SECONDS -lt $end ] || { m task show "$1" >&2; die "timed out waiting for task $1 to be $2"; }
    sleep 0.3
  done
}

repo="$root/r"; origin="$root/o.git"
git init -q --bare -b main "$origin" 2>/dev/null
git clone -q "$origin" "$repo" 2>/dev/null
git -C "$repo" checkout -q -b main
mkdir -p "$repo/.mason"
cat > "$repo/.mason/mason.toml" <<'TOML'
schema = 1
start = "explore"

[step.explore]
type = "agent"
category = "exploring"
next = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
max_rounds = 2
on_red = "develop"
next = "land"

[step.land]
type = "landing"
category = "landing"
TOML
printf 'mode = "direct"\n' > "$repo/.mason/landing.toml"
echo base > "$repo/README"
git -C "$repo" add -A
git -C "$repo" -c user.name=t -c user.email=t@t commit -qm pipeline
git -C "$repo" push -q origin main
git -C "$repo" checkout -q -b owner-work

cat > "$root/script.json" <<JSON
{"steps": {
  "explore": [[{"call": {"tool": "submit_plan", "args": {"summary": "add a file", "files": ["f.txt"], "approach": "write it", "acceptance_criteria": ["f.txt exists"]}}}]],
  "develop": [
    [
      {"say": "I will continue when the build reports"},
      {"sh": "[ \"\$MASON_TASK\" != 0 ] || '$PWD/$bin/mason' --data-dir '$root/d' --config-dir '$cdir' run --needs compile -- touch '$root/built' 2>'$root/agent-run.err'"},
      {"sh": "echo hello > f-\$MASON_TASK.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm hello"},
      {"call": {"tool": "submit_change", "args": {"summary": "added a file", "head": "\$HEAD"}}}
    ]
  ]
}}
JSON
printf 'echo tests ok\n' > "$root/t.sh"
cat > "$cdir/projects/p.toml" <<TOML
path = "$repo"
base = "main"
remote = "origin"
test = "sh $root/t.sh"
claude_bin = "$PWD/$bin/fake-claude"
agent_idle_alert_s = 2
agent_idle_stop_s = 8
[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML
: > "$root/masond.log"
"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$cdir" --heartbeat-ms 100 --sweep-ms 3600000 --agent-run-park-ms 500 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || exit 1

echo "== the only compile slot is held from outside"
m run --needs compile -- sh -c "touch '$root/held'; until [ -e '$root/release' ]; do sleep 0.1; done" 2>"$root/holder.err" &
holder=$!
end=$((SECONDS + 60))
until [ -e "$root/held" ]; do [ $SECONDS -lt $end ] || { cat "$root/holder.err" >&2; die "the holder got no slot"; }; sleep 0.1; done

echo "== an agent queues a build behind it and goes quiet"
m task add "first" --project p --body x >/dev/null
said=""
end=$((SECONDS + 90))
until grep -qF 'in line for compile' <<<"$said"; do
  [ $SECONDS -lt $end ] || { m task show 0 >&2; cat "$root/agent-run.err" >&2 || true; die "the task does not say what it waits for"; }
  sleep 0.3
  said=$(m task show 0 2>/dev/null | grep -F 'waits for its own command') || said=""
done
echo "  $said"
grep -qF '1st in line for compile' <<<"$said" || die "no place in line: $said"
quiet_from=$SECONDS

echo "== a second task runs on the freed session and lands meanwhile"
m task add "second" --project p --body x >/dev/null
wait_state 1 landed 120
[ ! -e "$root/built" ] || die "the build ran while the slot was held"

echo "== well past the stop limit: no alert, no restart"
while [ $((SECONDS - quiet_from)) -lt 20 ]; do sleep 0.5; done
alerts_out=$(m alerts 2>/dev/null) || alerts_out=""
if grep -qF 'agent in `develop` has been silent for' <<<"$alerts_out"; then die "alerted: $alerts_out"; fi
j=$(m task show 0 --json)
[ "$(pyget state <<<"$j")" = developing ] || die "the first task moved: $j"
[ -z "$(pyget host_losses.0.detail <<<"$j")" ] || die "the session was restarted: $j"

echo "== the slot comes free: the build runs and the first task lands"
touch "$root/release"
wait "$holder" || die "the holder failed"
wait_state 0 landed 120
[ -e "$root/built" ] || die "the build did not run"
j=$(m task show 0 --json)
[ "$(pyget failures <<<"$j")" = 0 ] || die "a failure was counted: $j"
[ -z "$(pyget host_losses.0.detail <<<"$j")" ] || die "the session was restarted: $j"
if grep -q -- "--resume" "$root/script.json.argv"; then die "a session was resumed"; fi
echo "s1495 passed"
