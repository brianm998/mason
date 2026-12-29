#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2103 exit test (task 1692): a release-setup session, with the scripted agent (fake-claude).
#  1. `mason release setup start app` starts a session; the agent files one code task and one
#     owner-action task through it (file_task), and reports progress.
#  2. The daemon is stopped and started again.
#  3. `mason release setup open app` returns the same session, with its transcript.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2103.XXXXXX); daemon=""
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  for hd in "$root"/d/h; do target/debug/step-host-ctl reap "$hd" >/dev/null 2>&1; done
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=target/debug
owner=${USER:-owner}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
fail() { echo "FAILED: $*" >&2; m task list >&2 2>&1 || echo "(task list failed)" >&2; tail -20 "$root/masond.log" >&2 || echo "(no daemon log)" >&2; exit 1; }
start_daemon() {
  "$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --max-concurrent 1 --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
  daemon=$!
  daemon_wait "$daemon" "$root/masond.log" m status || exit 1
}
stop_daemon() { if [ -n "$daemon" ]; then kill "$daemon" 2>/dev/null || echo "(daemon already gone)" >&2; wait "$daemon" 2>/dev/null || echo "(daemon exited nonzero)" >&2; fi; daemon=""; }
ci="git -c user.name=t -c user.email=t@t"

echo "== setup: a bare origin with no release.toml, and a scripted setup agent"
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
{"steps": {"release-setup": [[
  {"call": {"tool": "setup_progress", "args": {"step": "inventory", "state": "done"}}},
  {"call": {"tool": "file_task", "args": {"kind": "code", "title": "Add a release workflow", "body": "Add the release workflow the setup plan describes."}}},
  {"call": {"tool": "file_task", "args": {"kind": "owner_action", "title": "Add the signing secret", "summary": "The release workflow signs its build with a key only the owner can add as a repository secret.", "checklist": [{"name": "SIGNING_KEY", "scope": "repo", "how": "Add the signing key as a repository secret"}]}}},
  {"say": "I filed one code task and one owner-action task."}
]]}}
JSON
cat > "$root/c/projects/app.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "true"
claude_bin = "$PWD/$bin/fake-claude"
[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML
start_daemon

echo "== 1. start the setup; the agent files two tasks"
sid=$(m release setup start app --json | sed -n 's/^    "id": \([0-9]*\),$/\1/p' | head -1)
[ -n "$sid" ] || fail "no session id"
end=$((SECONDS + 90))
until [ "$(m task list --json 2>/dev/null | grep -c '"title"')" -ge 2 ]; do
  [ $SECONDS -lt $end ] || fail "the agent did not file two tasks"
  sleep 0.3
done
m task list | grep -q "Add a release workflow" || fail "the code task is missing"
m task list | grep -q "Add the signing secret" || fail "the owner-action task is missing"
echo "   two tasks filed in session #$sid"

echo "== 2. the daemon restarts"
until m session show "$sid" 2>/dev/null | grep -q "I filed one code task"; do
  [ $SECONDS -lt $end ] || fail "the agent's reply never came"
  sleep 0.3
done
stop_daemon
start_daemon

echo "== 3. reopening returns the same session and its conversation"
again=$(m release setup open app --json | sed -n 's/^    "id": \([0-9]*\),$/\1/p' | head -1)
[ "$again" = "$sid" ] || fail "reopen gave session $again, not $sid"
m session show "$sid" | grep -q "I filed one code task" || fail "the transcript was lost"
echo "s2103 exit test passed"
