#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Owner chat: provider, model and access per session, history and reopen (s1655, task 1621): a real
# masond with the scripted agent (fake-claude) on two accounts.
#  1. A session opens on the first account and answers.
#  2. It is switched to the second account; that account's first prompt carries the earlier
#     messages and then the new one; the next turn on it resumes and carries nothing again.
#  3. The session ends, is listed only by `list --all`, and reopens.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s1655.XXXXXX); daemon=""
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
fail() { echo "FAILED: $*" >&2; tail -20 "$root/masond.log" >&2 || echo "(no daemon log)" >&2; exit 1; }
ci="git -c user.name=t -c user.email=t@t"

echo "== setup: a bare origin, two accounts, a scripted agent that records each prompt"
git init -q --bare -b main "$root/origin.git"
git clone -q "$root/origin.git" "$root/repo" 2>/dev/null
git -C "$root/repo" checkout -q -b main
mkdir -p "$root/repo/.mason" "$root/c/projects" "$root/prompts"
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
rec() {  # SAYING: record the prompt as the next file in prompts/, then answer
  printf '[{"sh": "n=$(ls %s/prompts | wc -l | tr -d \\" \\"); printf %%s \\"$FAKE_PROMPT\\" > %s/prompts/p$n"}, {"say": "%s"}]' "$root" "$root" "$1"
}
cat > "$root/script.json" <<JSON
{"steps": {"chat": [$(rec "alpha answers: read the parser"), $(rec "beta answers: agreed"), $(rec "beta once more")]}}
JSON
cat > "$root/c/providers.toml" <<'TOML'
# SPDX-License-Identifier: GPL-3.0-or-later
[provider.alpha]
adapter = "claude"
billing = "free"

[provider.beta]
adapter = "claude"
billing = "free"
model = "sonnet"
TOML
cat > "$root/c/projects/p1.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "true"
claude_bin = "$PWD/$bin/fake-claude"
account = "alpha"
[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML
dport=$(python3 -I -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
printf '[daemon]\nport = %s\n' "$dport" > "$root/c/daemon.toml"
"$bin/masond" --data-dir "$root/d" --config-dir "$root/c" --max-concurrent 1 --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
until m status >/dev/null 2>&1; do kill -0 "$daemon" || { cat "$root/masond.log" >&2; exit 1; }; sleep 0.1; done

echo "== 1. the choices come from the accounts; a session opens on the first and answers"
choices=$(m session choices)
echo "$choices" | grep -q '^alpha (claude)' || fail "choices lack alpha: $choices"
echo "$choices" | grep -q '^beta (claude) · models: sonnet' || fail "choices lack beta's model: $choices"
# A proposed task never runs an agent of its own; the chat needs its worktree directory.
t=$(m task add "Quiet" --project p1 --body "talk about it" --proposed | sed -n 's/^Filed task #\([0-9]*\) .*/\1/p')
[ -n "$t" ] || fail "no task was filed"
mkdir -p "$root/d/w/p1/$t"
sid=$(m session open "$t" --account alpha | sed -n 's/^session #\([0-9]*\).*/\1/p')
[ -n "$sid" ] || fail "no session opened"
out=$(m session send "$sid" "first question")
echo "$out" | grep -q 'alpha answers' || fail "no answer from alpha: $out"
echo "   session #$sid answered on alpha"

echo "== 2. switch to the second account: its first prompt carries the earlier messages"
m session set "$sid" --account beta | grep -q 'account beta (claude)' || fail "the switch was not reported"
out=$(m session send "$sid" "second question")
echo "$out" | grep -q 'beta answers' || fail "no answer from beta: $out"
p1=$(cat "$root/prompts/p1")
case "$p1" in *"Owner: first question"*) ;; *) fail "the prompt lacks the first question: $p1";; esac
case "$p1" in *"Agent: alpha answers: read the parser"*) ;; *) fail "the prompt lacks alpha's answer: $p1";; esac
case "$p1" in *"# The owner writes"*"second question") ;; *) fail "the new message does not end the prompt: $p1";; esac
m session send "$sid" "third question" >/dev/null
[ "$(cat "$root/prompts/p2")" = "third question" ] || fail "the next turn replayed again: $(cat "$root/prompts/p2")"
echo "   the second account was given the conversation once, and then resumed"

echo "== 3. end, list with --all, reopen"
m session end "$sid" >/dev/null
m session list | grep -q "#$sid" && fail "an ended session is in the open list"
m session list --all | grep -q "#$sid .*ended" || fail "the ended session is not in list --all"
m session list --all --task "$t" | grep -q "#$sid" || fail "list --all --task lacks it"
m session reopen "$sid" | grep -q "reopened session #$sid" || fail "no reopen"
m session list | grep -q "#$sid .*open" || fail "the reopened session is not open"
echo "s1655 exit test passed"
