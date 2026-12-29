#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Tracker imports (s65) exit test: imports start proposed, a refused import is visible,
# a hand-filed task is adopted. A real masond, a fake GitHub per project, command steps.
# Project "self" (import_as default = proposed, every limit full):
#  1. The owner's own filings are accepted at max_open, queued or proposed (no count caps the
#     owner, s46); five issues become five proposed tasks, no alert; approving one runs it to
#     landed.
#  2. Closing an issue on the fake host cancels its proposed task.
#  3. A task titled "(GitHub #N)" is adopted: no second task; closing the issue cancels it.
#  4. Cancelling a linked task raises the relink alert; `task relink` (owner only) clears it.
# Project "queued" (import_as = "queued", [self] max_open = 1):
#  5. An outside issue (a stranger's, labeled for MASON) fills the one slot; two more are not
#     imported; the alert names them and the limit, `--pending-issues` lists them; both clear
#     once they import. (The owner's own issues are never held back by a count, s46.)
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s65.XXXXXX); daemon=""; gh=""; gh2=""
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  [ -n "$gh" ] && kill -9 "$gh" 2>/dev/null || true
  [ -n "$gh2" ] && kill -9 "$gh2" 2>/dev/null || true
  for f in "$root"/d/h/*/host.kv; do
    [ -e "$f" ] || continue
    for k in host_pid child_pid; do pid=$(sed -n "s/^$k=//p" "$f"); [ "${pid:-0}" -gt 1 ] 2>/dev/null || continue; kill -9 "-$pid" 2>/dev/null || kill -9 "$pid" 2>/dev/null || true; done
  done
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=target/debug
owner=${USER:-owner}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
fail() { echo "FAILED: $*" >&2; set +e; m task list >&2 2>&1; m alerts >&2 2>&1; tail -20 "$root/masond.log" >&2; exit 1; }
# An outside issue: a stranger's, labeled for MASON (imported, and counted against the limits).
outside() {  # NUMBER
  printf ' {"number": %s, "node_id": "I_%s", "title": "Issue %s", "body": "text", "state": "open", "user": {"login": "stranger"}, "labels": [{"name": "mason"}]}' "$1" "$1" "$1"
}
issue() {  # NUMBER STATE
  printf ' {"number": %s, "node_id": "I_%s", "title": "Issue %s", "body": "text", "state": "%s", "user": {"login": "%s"}, "labels": []}' "$1" "$1" "$1" "$2" "$owner"
}
gh_issues() {  # DIR then issue objects
  local dir=$1; shift; local out="[" sep=""
  for i in "$@"; do out="$out$sep$i"; sep=","; done
  printf '%s]\n' "$out" > "$dir/issues.json.tmp"; mv "$dir/issues.json.tmp" "$dir/issues.json"
}
state_of() { m task show "$1" --json 2>/dev/null | sed -n 's/^  "state": "\(.*\)",$/\1/p' || true; }
wait_state() { local end=$((SECONDS + $3)); until [ "$(state_of "$1")" = "$2" ]; do [ $SECONDS -lt $end ] || fail "timed out waiting for task $1 to be $2 (is $(state_of "$1"))"; sleep 0.2; done; }
id_of() { m task list | grep "$1" | head -1 | sed -E 's/^#?([0-9]+).*/\1/' || true; }
count_of() { m task list | awk -v p="$1" '/^#/ && index($0, p) { n++ } END { print n + 0 }'; }
alerts_have() { m alerts | grep -q "$1" || { m alerts >&2; fail "no alert saying: $1"; }; }
alerts_lack() { ! m alerts | grep -q "$1" || { m alerts >&2; fail "an alert still says: $1"; }; }
has_task() { [ -n "$(id_of "$1")" ]; }
is_state() { [ "$(state_of "$1")" = "$2" ]; }
says() { m alerts | grep -q "$1"; }
silent() { ! says "$1"; }
# The daemon reads the tracker in the background: ask again until the condition holds.
wait_for() {  # WHAT TASK-TO-REFRESH CONDITION...
  local what=$1 t=$2 end=$((SECONDS + 60)); shift 2
  until "$@"; do
    [ $SECONDS -lt $end ] || fail "$what (after 60 s)"
    m task refresh "$t" >/dev/null; sleep 0.5
  done
}
task_for() { wait_for "no task for $1" "$2" has_task "$1"; }  # ISSUE-TITLE TASK-TO-REFRESH

echo "== setup: two repositories, two projects, two fake GitHubs"
mkdir -p "$root/gh" "$root/gh2" "$root/c/projects"
for g in gh gh2; do echo '[]' > "$root/$g/issues.json"; echo '{}' > "$root/$g/deps.json"; done
"$bin/fake-github" "$root/gh" "$root/gh.port" 2>"$root/gh.log" & gh=$!
"$bin/fake-github" "$root/gh2" "$root/gh2.port" 2>"$root/gh2.log" & gh2=$!
until [ -s "$root/gh.port" ] && [ -s "$root/gh2.port" ]; do sleep 0.05; done
port=$(cat "$root/gh.port"); port2=$(cat "$root/gh2.port")
hold="$root/hold"; touch "$hold"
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
command = "case $(git symbolic-ref -q --short HEAD) in mason/int/*|'') exit 0;; esac; while [ -e HOLDFILE ]; do sleep 0.2; done; f=$(mktemp ./f-XXXXXX) && echo work > $f && git add -A && git -c user.name=t -c user.email=t@t commit -qm work"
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
sed -i.bak "s|HOLDFILE|$hold|" "$root/repo/.mason/mason.toml"; rm "$root/repo/.mason/mason.toml.bak"
printf 'mode = "direct"\n' > "$root/repo/.mason/landing.toml"
echo base > "$root/repo/base.txt"
git -C "$root/repo" add -A
git -C "$root/repo" -c user.name=t -c user.email=t@t commit -qm "pipeline"
git -C "$root/repo" push -q origin main
git clone -q "$root/origin.git" "$root/repo2" 2>/dev/null
git -C "$root/repo2" checkout -q main
cat > "$root/c/projects/self.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "true"
claude_bin = "$PWD/$bin/fake-claude"

[self]
max_open = 1
per_week = 1
max_steps = 1

[tracker]
kind = "github"
refine = "off"
api = "http://127.0.0.1:$port"
repo = "o/r"
token = "env:FAKE_GITHUB_TOKEN"
owner_logins = ["$owner"]
interval_s = 300
TOML
cat > "$root/c/projects/queued.toml" <<TOML
path = "$root/repo2"
base = "main"
remote = "origin"
test = "true"
claude_bin = "$PWD/$bin/fake-claude"

[self]
max_open = 1

[tracker]
kind = "github"
refine = "off"
api = "http://127.0.0.1:$port2"
repo = "o/r2"
token = "env:FAKE_GITHUB_TOKEN"
interval_s = 300
import_as = "queued"
TOML
export FAKE_GITHUB_TOKEN=recorded-test-token
"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || exit 1

echo "== 1. the limits are full; the owner's filings and five imports are still accepted"
m task add "seed" --project self --explored >/dev/null || fail "the seed task"
wait_state 0 developing 60
out=$(m task add "queued one" --project self --explored 2>&1) || fail "the owner's queued filing was refused at max_open: $out"
out=$(m task add "a proposal" --project self --proposed 2>&1) || fail "--proposed was refused at max_open: $out"
m self | grep '^self:' | grep -q '0/1 open' || fail "the owner's tasks were counted: $(m self)"
echo "   the owner's queued and proposed filings are accepted at max_open, and not counted"
G=$root/gh
gh_issues $G "$(issue 401 open)" "$(issue 402 open)" "$(issue 403 open)" "$(issue 404 open)" "$(issue 405 open)"
for n in 401 402 403 404 405; do
  task_for "Issue $n" 0; t=$(id_of "Issue $n")
  [ "$(state_of "$t")" = proposed ] || fail "issue $n's task #$t is $(state_of "$t"), not proposed"
done
echo "   five issues, five proposed tasks"
alerts_lack 'not imported'
m task list --pending-issues | grep -q 'no issues waiting' || fail "--pending-issues lists something"

echo "== approve one and watch it run"
t401=$(id_of "Issue 401")
m task approve "$t401" >/dev/null
rm -f "$hold"
wait_state "$t401" landed 120
echo "   task #$t401 (issue 401) landed after approval"
for n in 403 404 405; do [ "$(state_of "$(id_of "Issue $n")")" = proposed ] || fail "issue $n started without approval"; done

echo "== 2. closing an issue on the host cancels its proposed task"
gh_issues $G "$(issue 401 open)" "$(issue 402 closed)" "$(issue 403 open)" "$(issue 404 open)" "$(issue 405 open)"
wait_for "issue 402's task was not canceled" 0 is_state "$(id_of 'Issue 402')" canceled
echo "   issue 402 closed, its task canceled"

echo "== 3. a hand-filed task titled (GitHub #N) is adopted"
before=$(m task list | grep -c '^#')
m task add "Hand filed (GitHub #406)" --project self --proposed >/dev/null
# Issue 407 is listed after 406: once it has a task, the same pass has dealt with 406.
gh_issues $G "$(issue 401 open)" "$(issue 402 closed)" "$(issue 403 open)" "$(issue 404 open)" "$(issue 405 open)" "$(issue 406 open)" "$(issue 407 open)"
task_for "Issue 407" 0
hand=$(id_of 'Hand filed')
gh_issues $G "$(issue 401 open)" "$(issue 402 closed)" "$(issue 403 open)" "$(issue 404 open)" "$(issue 405 open)" "$(issue 406 closed)" "$(issue 407 open)"
wait_for "the hand-filed task #$hand was not canceled" 0 is_state "$hand" canceled
# The hand-filed task and 407's: none of its own for 406.
after=$(m task list | grep -c '^#')
[ "$after" = $((before + 2)) ] || fail "issue 406 was imported again: $before tasks before, $after after"
[ "$(count_of '406')" = 1 ] || fail "two tasks mention 406"
echo "   task #$hand was linked to issue 406 (closing the issue cancelled it); no duplicate"

echo "== 4. a cancelled linked task raises the relink alert; relink clears it"
t403=$(id_of 'Issue 403')
m task cancel "$t403" >/dev/null
wait_state "$t403" canceled 30
wait_for "no relink alert" 0 says 'mason task relink'
alerts_have '#403'
m task list --pending-issues | grep -q '#403' || fail "--pending-issues does not list 403"
m alerts | grep 'relink' | sed 's/^/   /' | head -2
new=$(m task add "Replacement for 403" --project self --proposed | sed -nE 's/^Filed task #([0-9]+).*/\1/p')
if out=$(MASON_RUN_TOKEN=r999999.00 MASON_AS="$USER" m task relink "$new" --issue 403 2>&1); then fail "a non-owner credential relinked: $out"; fi
echo "   a non-owner credential is refused"
if out=$(m task relink "$t403" --issue 403 2>&1); then fail "relinked to a cancelled task"; fi
m task relink "$new" --issue 403 >/dev/null || fail "the owner's relink failed"
wait_for "the relink alert did not clear" 0 silent 'mason task relink'
m task list --pending-issues | grep -q 'no issues waiting' || fail "--pending-issues still lists something"
echo "   relinked task #$new to issue 403; alert and list cleared"

echo "== 5. queued project: a refused import is visible and clears when they import"
touch "$hold"
m task add "seed2" --project queued --explored >/dev/null || fail "the second seed"
s2=$(id_of seed2); wait_state "$s2" developing 60
Q=$root/gh2
gh_issues $Q "$(outside 500)"
task_for 'Issue 500' "$s2"
t500=$(id_of 'Issue 500')
wait_state "$t500" developing 60
gh_issues $Q "$(outside 500)" "$(outside 501)" "$(outside 502)"
wait_for "no alert for the refused imports" "$s2" says '2 issues not imported (#501, #502)'
alerts_have 'limit is 1'
m alerts | grep 'not imported' | sed 's/^/   /' | head -1
m task list --pending-issues | grep -q '#501' || fail "--pending-issues does not list 501"
m task list --pending-issues | grep -q '#502' || fail "--pending-issues does not list 502"
rm -f "$hold"
wait_state "$s2" landed 120
end=$((SECONDS + 120))
until [ -n "$(id_of 'Issue 501')" ] && [ -n "$(id_of 'Issue 502')" ] && ! m alerts | grep -q 'not imported'; do
  [ $SECONDS -lt $end ] || fail "the issues were not both imported and the alert cleared"
  m task refresh "$s2" >/dev/null; sleep 1
done
[ "$(state_of "$(id_of 'Issue 501')")" != proposed ] || fail "a queued import was left proposed"
echo "   both imported (queued), alert cleared"

trap - EXIT; cleanup
echo "s65 OK"
