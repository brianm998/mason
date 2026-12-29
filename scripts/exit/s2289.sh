#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2289 exit test (#2249): an owner-action task carries readable steps and each item's status.
# A real masond with a scratch project (no `[services.secrets]`) and a scripted release-setup
# session that files an owner-action task with two items, one of them `manual`, through the
# setup filing path. `mason task show` prints both items, both tick commands and "0 of 2 done";
# ticking both closes the task. State is polled, never timed.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2289.XXXXXX); daemon=""
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  target/debug/step-host-ctl reap "$root/d/h" >/dev/null 2>&1 || true
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=$PWD/target/debug
owner=${USER:-owner}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
fail() {  # the reason last, so a log tail shows it
  set +e
  tail -15 "$root/masond.log" >&2
  m task show 0 2>&1 | grep -v '^    |' | head -60 >&2
  echo "FAILED: $*" >&2
  exit 1
}
state() { m task show "$1" --json 2>/dev/null | sed -n 's/^  "state": "\(.*\)",$/\1/p'; }
export MASON_NO_MDNS=1
# The CLI acts as the owner: only the owner may tick an owner-action item.
export MASON_AS=$owner
unset MASON_NODE

echo "== setup: a repository, a scripted release-setup agent and a daemon"
mkdir -p "$root/c/projects"
git init -q -b main "$root/repo"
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
TOML
echo scratch > "$root/repo/README"
git -C "$root/repo" add -A
git -C "$root/repo" -c user.name=t -c user.email=t@t commit -qm "base"

cat > "$root/script.json" <<'JSON'
{"steps": {"release-setup": [[
  {"call": {"tool": "file_task", "args": {"kind": "owner_action", "title": "Release secrets",
    "summary": "The first release signs with this key and is published by hand; only the owner can do either.",
    "checklist": [
      {"name": "SIGNING_KEY", "scope": "repo", "how": "Export the signing key", "encode": "base64"},
      {"name": "Publish the draft", "scope": "manual", "how": "Press Publish on the draft release",
       "verify": "the release page is public"}]}}},
  {"say": "Filed one owner-action task."}
]]}}
JSON
# No grace: the last tick closes the task at once (the default waits a minute, #2328).
printf '[owner_action]\nclose_grace_s = 0\n' > "$root/c/resources.toml"
cat > "$root/c/projects/scratch.toml" <<TOML
path = "$root/repo"
base = "main"
test = "true"
claude_bin = "$bin/fake-claude"

[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML
"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 \
  --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || exit 1

echo "== the setup session files the owner-action task"
m release setup start scratch >/dev/null || fail "release setup start"
end=$((SECONDS + 120))
until [ "$(state 0)" = queued ]; do
  [ $SECONDS -lt $end ] || fail "the setup session never filed the owner-action task"
  sleep 0.2
done

echo "== task show prints both items, both tick commands and 0 of 2 done"
show=$(m task show 0) || fail "task show"
for want in \
  "1. SIGNING_KEY (repo): not done" \
  "2. Publish the draft (manual): not done" \
  "mark done: mason task tick 0 SIGNING_KEY" \
  "mark done: mason task tick 0 'Publish the draft'" \
  "0 of 2 done"; do
  grep -qF -- "$want" <<<"$show" || fail "task show lacks: $want"
done
body=$(m task show 0 --json) || fail "task show --json"
grep -qF 'mason task tick 0 SIGNING_KEY' <<<"$body" || fail "the body has no tick command"
grep -qF 'services.secrets' <<<"$body" || fail "the body does not say MASON cannot check the items"

echo "== ticking both closes the task"
out=$(m task tick 0 SIGNING_KEY 2>&1) || fail "tick SIGNING_KEY: $out"
grep -qF "1 of 2 done" <<<"$out" || fail "the first tick does not say 1 of 2 done: $out"
[ "$(state 0)" = queued ] || fail "one tick closed the task"
out=$(m task tick 0 "Publish the draft" 2>&1) || fail "tick 'Publish the draft': $out"
grep -qF "is closed" <<<"$out" || fail "the last tick did not say the task closed: $out"
[ "$(state 0)" = landed ] || fail "the task is $(state 0), not closed"
echo "s2289 passed"
