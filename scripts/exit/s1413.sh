#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 1413 exit test: the network allowlist (decision 1403). A real masond with the scripted
# agent (fake-claude); no model, no network. The agent's command to a host outside the
# allowlist is refused by MASON's proxy, and the refusal shows on the task.
# By default `sandbox-exec` is a stand-in that keeps the profile and runs the command, so this
# runs everywhere and proves the proxy and the record, not the sandbox's enforcement.
# MASON_S1413_REAL=1 (scripts/exit/s1413-real.sh) uses the machine's own sandbox-exec.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s1413.XXXXXX); daemon=""
stop_daemon() {
  if [ -n "$daemon" ]; then kill -9 "$daemon" 2>/dev/null || true; wait "$daemon" 2>/dev/null || true; fi
  daemon=""
}
kill_hosts() {
  # Verified before it is killed: a stale pid in a registry may belong to someone else now.
  for hd in "$root"/d/h; do target/debug/step-host-ctl reap "$hd" >/dev/null 2>&1; done
}
cleanup() { stop_daemon; kill_hosts; rm -rf "$root" 2>/dev/null || { sleep 1; rm -rf "$root"; }; }
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=target/debug
owner=${USER:-owner}
cdir="$root/c"; mkdir -p "$cdir/projects"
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

if [ "${MASON_S1413_REAL:-0}" != 1 ]; then
  mkdir "$root/shim"
  cat > "$root/shim/sandbox-exec" <<SH
#!/bin/sh
[ "\$1" = -p ] || exit 64
printf '%s\n' "\$2" >> "$root/profile"
shift 2
exec "\$@"
SH
  chmod +x "$root/shim/sandbox-exec"
  PATH="$root/shim:$PATH"
fi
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

cat > "$root/script.json" <<'JSON'
{"steps": {
  "explore": [[{"call": {"tool": "submit_plan", "args": {"summary": "add a file", "files": ["f.txt"], "approach": "write it", "acceptance_criteria": ["f.txt exists"]}}}]],
  "develop": [[
    {"sh": "if curl -sS -m 30 https://blocked.example/secret >/dev/null 2>&1; then echo reached > f.txt; else echo refused > f.txt; fi"},
    {"sh": "git add -A && git -c user.name=t -c user.email=t@t commit -qm hello"},
    {"call": {"tool": "submit_change", "args": {"summary": "added a file", "head": "$HEAD"}}}
  ]]
}}
JSON
printf 'echo tests ok\n' > "$root/t.sh"
cat > "$cdir/projects/p.toml" <<TOML
path = "$repo"
base = "main"
remote = "origin"
test = "sh $root/t.sh"
claude_bin = "$PWD/$bin/fake-claude"
sandbox = "sandbox-exec"
network = "allowlist"
network_hosts = ["allowed.example"]
[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML
: > "$root/masond.log"
"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$cdir" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
until m status >/dev/null 2>&1; do kill -0 "$daemon" || { cat "$root/masond.log" >&2; exit 1; }; sleep 0.1; done

m task add "add a file" --project p --body x >/dev/null
wait_state 0 landed 600

[ "$(git -C "$origin" show main:f.txt)" = refused ] || die "the command reached the blocked host"
shown=$(m task show 0 --json | pyget blocked)
[ "$shown" = '["blocked: blocked.example:443 (develop)"]' ] || die "the task shows: $shown"
m task show 0 | grep -qF 'network   blocked: blocked.example:443 (develop)' || die "task show does not list the refusal"
if [ "${MASON_S1413_REAL:-0}" != 1 ]; then
  grep -qF '(deny network*)' "$root/profile" || die "the profile does not deny the network"
  grep -qF '(allow network-outbound (remote ip "localhost:' "$root/profile" || die "the profile does not allow the proxy"
fi
grep -q '^Summary: ' docs/stages/s1413.md
echo "OK s1413"
