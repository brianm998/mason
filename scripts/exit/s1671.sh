#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 1671 exit test: approving protected file changes in advance, with a real masond in
# `holds = "owner"` mode and the fake agent. Two tasks each touch a protected file. The one the
# owner approved in advance (`mason task approve-protected`) lands without waiting; the other
# waits until the flag is turned on, then lands.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s1671.XXXXXX); daemon=""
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
jq_state() { sed -n 's/^  "state": "\(.*\)",$/\1/p'; }
wait_state() {  # TASK STATE SECONDS
  local end=$((SECONDS + $3))
  until [ "$(m task show "$1" --json 2>/dev/null | jq_state)" = "$2" ]; do
    [ $SECONDS -lt $end ] || { echo "timed out waiting for task $1 to be $2" >&2; m task show "$1" >&2 || true; exit 1; }
    sleep 0.3
  done
}
wait_held() {  # TASK SECONDS: the task shows that it waits for the owner
  local end=$((SECONDS + $2))
  until m task show "$1" 2>/dev/null | grep -q 'waiting for your approval'; do
    [ $SECONDS -lt $end ] || { echo "task $1 never waited for approval" >&2; m task show "$1" >&2 || true; exit 1; }
    sleep 0.3
  done
}
on_origin() { git -C "$root/origin.git" cat-file -e "main:$1" 2>/dev/null; }

git init -q --bare -b main "$root/origin.git"
git clone -q "$root/origin.git" "$root/repo" 2>/dev/null
git -C "$root/repo" checkout -q -b main
mkdir -p "$root/repo/crates/engine/tests" "$root/repo/crates/daemon/src" "$root/repo/docs"
printf '#[test]\nfn pairs() {\n    assert_eq!(a, 1);\n    assert_eq!(b, 2);\n}\n' > "$root/repo/crates/engine/tests/matrix.rs"
echo '// the rules' > "$root/repo/crates/daemon/src/protect.rs"
echo notes > "$root/repo/docs/notes.md"
git -C "$root/repo" add -A
git -C "$root/repo" -c user.name=t -c user.email=t@t commit -qm init
git -C "$root/repo" push -q origin main
git -C "$root/repo" checkout -q -b owner-work

# The scripted agent makes a different change per task (the directory is named after the task).
mkdir -p "$root/c/projects"
turn='{"sh": "case $(basename \"$PWD\") in 0) mkdir -p crates/testing/src; echo changed > crates/testing/src/verdict.rs;; 1) echo \"// changed\" > crates/daemon/src/protect.rs;; esac; git add -A && git -c user.name=t -c user.email=t@t commit -qm change"}, {"call": {"tool": "submit_change", "args": {"summary": "done", "head": "$HEAD"}}}'
echo "{\"steps\": {\"develop\": [[$turn]]}}" > "$root/script.json"
cat > "$root/c/projects/mason.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "true"
claude_bin = "$PWD/$bin/fake-claude"
[self]
holds = "owner"
max_open = 5
[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML
"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --max-concurrent 4 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || exit 1

echo "== 1. two tasks touch a protected file; the owner approves the first in advance"
m task add "edit a verdict" --project mason --explored --body "x" >/dev/null   # 0
m task add "edit the rules" --project mason --explored --body "x" >/dev/null   # 1
m task approve-protected 0 | grep -q "approve protected file changes on"
wait_state 0 landed 120
echo "task #0 landed without waiting for the owner"
wait_held 1 120
sleep 1
[ "$(m task show 1 --json 2>/dev/null | jq_state)" != "landed" ] || { echo "task 1 landed unapproved" >&2; exit 1; }
echo "task #1 waits for the owner"

echo "== 2. turning the flag on releases the waiting task"
m task approve-protected 1 | grep -q "approve protected file changes on"
wait_state 1 landed 120
echo "task #1 landed once the flag was on"
echo "s1671 OK"
