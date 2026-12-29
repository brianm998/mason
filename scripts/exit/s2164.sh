#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2164 exit test: the New Project session (task 2113). A real masond with the scripted agent.
# A session is opened over HTTP, two scripted turns follow (the brief, then the starter files
# and ready_to_create), Create is pressed for a local brief, and the project is registered, its
# repository has .mason/mason.toml on the base branch, and the proof task exists as proposed.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
command -v python3 >/dev/null || { echo "s2164 needs python3" >&2; exit 1; }
root=$(mktemp -d /tmp/mason-s2164.XXXXXX); daemon=""
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=$PWD/target/debug
owner=${USER:-$(id -un)}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
fail() { set +e; echo "FAILED: $*" >&2; tail -30 "$root/masond.log" >&2; exit 1; }
js() { python3 -I -c "import json,sys; d=json.load(open(sys.argv[1])); print(eval(sys.argv[2]))" "$root/out" "$1"; }

echo "== setup: a registered project to borrow the agent settings from, and a root for new ones"
mkdir -p "$root/c/projects" "$root/repo" "$root/new"
git init -q --bare -b main "$root/origin.git"
git clone -q "$root/origin.git" "$root/repo" 2>/dev/null
git -C "$root/repo" checkout -q -b main
echo base > "$root/repo/base.txt"
git -C "$root/repo" add -A
git -C "$root/repo" -c user.name=t -c user.email=t@t commit -qm init
git -C "$root/repo" push -q origin main
git -C "$root/repo" checkout -q -b owner-work
printf '[onboarding]\nroots = ["%s"]\n' "$root/new" > "$root/c/daemon.toml"
cat > "$root/script.json" <<JSON
{"steps": {"newproject": [
 [{"call": {"tool": "update_brief", "args": {"name": "Notes", "id": "notes", "platforms": ["CLI"]}}},
  {"say": "A few questions: what is it for?"}],
 [{"call": {"tool": "update_brief", "args": {"summary": "A notes app", "host": "local", "directory": "notes"}}},
  {"sh": "mkdir -p src && printf '# Notes\\\\n' > README.md && printf 'fn main() {}\\\\n' > src/main.rs"},
  {"call": {"tool": "draft_files", "args": {"files": [{"path": "README.md", "reason": "what it is"}, {"path": "src/main.rs", "reason": "entry point"}]}}},
  {"call": {"tool": "ready_to_create", "args": {"summary": "A notes app", "owner_confirmed": true}}},
  {"say": "Press Create."}]
]}}
JSON
cat > "$root/c/projects/scratch.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "true"
claude_bin = "$bin/fake-claude"
step_timeout_s = 120
[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML
"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" test -s "$root/d/daemon.json" || fail "masond exited"
port=$(python3 -I -c "import json,sys; print(json.load(open(sys.argv[1]))['port'])" "$root/d/daemon.json")
api() {  # WHO METHOD PATH [BODY]: prints the status code, body in $root/out
  curl -H "x-mason-secret: $(cat "$root/d/owner.secret")" -s -o "$root/out" -w '%{http_code}' -X "$2" -H "x-mason-as: $1" -H 'content-type: application/json' \
    ${4:+--data "$4"} "http://127.0.0.1:$port$3"
}
agent_api() {  # METHOD PATH [BODY]: as api, with a run token no live run holds in place of the secret
  curl -H "x-mason-run-token: r999999.00" -s -o "$root/out" -w '%{http_code}' -X "$1" -H "x-mason-as: $owner" -H 'content-type: application/json' \
    ${3:+--data "$3"} "http://127.0.0.1:$port$2"
}
daemon_wait "$daemon" "$root/masond.log" m status || fail "masond exited"
turns_ge() { api "$owner" GET "/sessions/$id" >/dev/null; [ "$(js "d['session']['turns']")" -ge "$1" ] && [ "$(js "d['session']['state']")" = open ]; }
wait_turns() {
  local end=$((SECONDS + 90))
  until turns_ge "$1"; do [ $SECONDS -lt $end ] || fail "turn $1 did not finish"; sleep 0.3; done
}

echo "== a non-owner credential is refused; the owner opens a session"
# (A name sent in x-mason-as is no longer authority: decision 2272. A run token no live run holds is
# the credential of a non-owner, and is refused, whatever name it writes.)
[ "$(agent_api POST /newproject '{}')" = 401 ] || fail "a non-owner credential opened a session"
[ "$(api "$owner" POST /newproject '{}')" = 200 ] || fail "open: $(cat "$root/out")"
id=$(js "d['session']['id']")
[ "$(js "d['session']['kind']")" = newproject ] || fail "wrong kind: $(cat "$root/out")"
wait_turns 1

echo "== Create before the agent said ready is refused"
[ "$(api "$owner" POST "/newproject/$id/create")" = 409 ] || fail "Create before ready: $(cat "$root/out")"
[ ! -e "$root/new/notes" ] || fail "something was made before ready"

echo "== the second turn: the starter files and ready_to_create"
[ "$(api "$owner" POST "/sessions/$id/messages" '{"text": "A notes app for me, a CLI in Rust"}')" = 200 ] || fail "message"
wait_turns 2
[ "$(api "$owner" GET "/newproject/$id")" = 200 ] || fail "show"
[ "$(js "d['ready']")" = True ] || fail "not ready: $(cat "$root/out")"
[ "$(js "d['brief']['name']")" = Notes ] || fail "brief: $(cat "$root/out")"

echo "== Create"
[ "$(api "$owner" POST "/newproject/$id/create")" = 200 ] || fail "Create: $(cat "$root/out")"
[ "$(js "d['project']")" = notes ] || fail "project: $(cat "$root/out")"
git -C "$root/new/notes" show main:.mason/mason.toml >/dev/null || fail ".mason/mason.toml is not on main"
git -C "$root/new/notes" show main:src/main.rs >/dev/null || fail "the starter file is not on main"
[ "$(api "$owner" GET /status)" = 200 ] || fail "status"
js "'notes' in d['projects']" | grep -q True || fail "notes is not registered: $(cat "$root/out")"
m task list --json > "$root/out"
js "[t['state'] for t in d['tasks'] if 'proves MASON works' in t['title']]" | grep -q "proposed" \
  || fail "the proof task is not proposed: $(cat "$root/out")"
echo "ok: s2164"
