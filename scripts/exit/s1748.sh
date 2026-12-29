#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Tracker listing (s1748) exit test: every open issue is read, not the first 100.
# A real masond and a fake GitHub (loopback only) holding 250 open issues.
#  1. An owner issue on page 3 is imported.
#  2. Closing it afterwards cancels its task.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s1748.XXXXXX); daemon=""; gh=""
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  [ -n "$gh" ] && kill -9 "$gh" 2>/dev/null || true
  # Verified before it is killed: a stale pid in a registry may belong to someone else now.
  for hd in "$root"/d/h; do target/debug/step-host-ctl reap "$hd" >/dev/null 2>&1; done
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=target/debug
owner=${USER:-owner}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
fail() { echo "FAILED: $*" >&2; m task list >&2 2>&1 || true; m self >&2 2>&1 || true; tail -20 "$root/masond.log" >&2 || true; exit 1; }
tasks() { m task list --json | grep -c '"id"' || true; }
issue() {  # NUMBER AUTHOR LABEL-JSON
  printf ' {"number": %s, "node_id": "I_%s", "title": "Issue %s", "body": "text", "state": "open", "user": {"login": "%s"}, "labels": %s}' "$1" "$1" "$1" "$2" "$3"
}
gh_issues() {  # issue objects as arguments
  local out="[" sep=""
  for i in "$@"; do out="$out$sep$i"; sep=","; done
  printf '%s]\n' "$out" > "$root/gh/issues.json.tmp"; mv "$root/gh/issues.json.tmp" "$root/gh/issues.json"
}
refresh() { m task refresh 0 >/dev/null; sleep 1; }  # task #0 is the owner's seed task
self_line() { m self | grep '^self:'; }
M='[{"name": "mason"}]'

echo "== setup: a bare repository, a project with [self] per_week = 50, and a fake GitHub"
mkdir -p "$root/gh" "$root/c/projects"
echo '[]' > "$root/gh/issues.json"; echo '{}' > "$root/gh/deps.json"
"$bin/fake-github" "$root/gh" "$root/gh.port" 2>"$root/gh.log" &
gh=$!
until [ -s "$root/gh.port" ]; do sleep 0.05; done
port=$(cat "$root/gh.port")
git init -q --bare -b main "$root/origin.git"
git clone -q "$root/origin.git" "$root/repo" 2>/dev/null
git -C "$root/repo" checkout -q -b main
mkdir -p "$root/repo/.mason"
cat > "$root/repo/.mason/mason.toml" <<'TOML'
schema = 1
start = "develop"

[step.develop]
type = "command"
category = "developing"
command = "f=$(mktemp ./f-XXXXXX) && echo work > $f && git add -A && git -c user.name=t -c user.email=t@t commit -qm work"
next = "test"

[step.test]
type = "test"
category = "testing"
max_rounds = 1
on_red = "develop"
next = "land"

[step.land]
type = "landing"
category = "landing"
TOML
printf 'mode = "direct"\n' > "$root/repo/.mason/landing.toml"
echo base > "$root/repo/base.txt"
git -C "$root/repo" add -A
git -C "$root/repo" -c user.name=t -c user.email=t@t commit -qm "pipeline"
git -C "$root/repo" push -q origin main
cat > "$root/c/projects/self.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "true"

[self]
max_open = 7
per_week = 50

[tracker]
kind = "github"
api = "http://127.0.0.1:$port"
repo = "o/r"
token = "env:FAKE_GITHUB_TOKEN"
interval_s = 300
# Imports start proposed by default (since b14ad6a); the cap is on work taken in.
import_as = "queued"
owner_logins = ["$owner"]
TOML
export FAKE_GITHUB_TOKEN=recorded-test-token
"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || exit 1
# Nothing starts: every task stays queued, so none has begun a step.
m pause --mode claims --for 1h >/dev/null
# A seed task (the owner's, so not counted), to ask the tracker through.
m task add "seed" --project self --explored >/dev/null || fail "the seed task"


echo "== 1. 250 open issues: the owner's, number 1, is on page 3 (newest first)"
all=()
for n in $(seq 1 250); do
  if [ "$n" = 1 ]; then who="$owner"; else who=stranger; fi
  all+=("$(issue "$n" "$who" '[]')")
done
gh_issues "${all[@]}"
refresh
[ "$(tasks)" = 2 ] || fail "the owner's issue on page 3 was not imported"
grep -q 'page=3' "$root/gh/requests.log" || fail "page 3 was never asked for"

echo "== 2. closing it cancels its task"
sed -i.bak 's/"number": 1, "node_id": "I_1", "title": "Issue 1", "body": "text", "state": "open"/"number": 1, "node_id": "I_1", "title": "Issue 1", "body": "text", "state": "closed"/' "$root/gh/issues.json"
refresh
m task list | grep -i 'Issue 1' | grep -qi cancel || fail "the closed issue's task was not canceled"
echo "ok"
