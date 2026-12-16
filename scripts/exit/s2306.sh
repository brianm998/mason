#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Owner chat question cards (s2306, task 2263): a real masond with the scripted agent (fake-claude).
#  1. A task chat's turn calls offer_choices: the session's messages hold one `choices` row with
#     2 to 4 options and one recommended index.
#  2. A reply sent with --answers names that card in its meta; the next turn's suggest_reply
#     stores a `suggestion` row.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
command -v python3 >/dev/null || { echo "s2306 needs python3" >&2; exit 1; }
root=$(mktemp -d /tmp/mason-s2306.XXXXXX); daemon=""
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

echo "== setup: a bare origin, a project, a scripted chat agent"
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
{"steps": {"chat": [
  [{"say": "Two ways are open. Which way?"},
   {"call": {"tool": "offer_choices", "args": {"question": "Which way?", "recommended": 1,
     "options": [{"label": "Left"}, {"label": "Right", "detail": "shorter"}, {"label": "Neither"}]}}}],
  [{"say": "Going right."},
   {"call": {"tool": "suggest_reply", "args": {"text": "Thanks, carry on."}}}]
]}}
JSON
cat > "$root/c/projects/p1.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "true"
claude_bin = "$PWD/$bin/fake-claude"
[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML
dport=$(python3 -I -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
printf '[daemon]\nport = %s\n' "$dport" > "$root/c/daemon.toml"
"$bin/masond" --data-dir "$root/d" --config-dir "$root/c" --max-concurrent 1 --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
until m status >/dev/null 2>&1; do kill -0 "$daemon" || { cat "$root/masond.log" >&2; exit 1; }; sleep 0.1; done

echo "== 1. the agent offers choices; a choices row is stored"
# A proposed task never runs an agent of its own; the chat needs its worktree directory.
t=$(m task add "Pick a way" --project p1 --body "talk about it" --proposed | sed -n 's/^Filed task #\([0-9]*\) .*/\1/p')
[ -n "$t" ] || fail "no task was filed"
mkdir -p "$root/d/w/p1/$t"
sid=$(m session open "$t" | sed -n 's/^session #\([0-9]*\).*/\1/p')
[ -n "$sid" ] || fail "no session opened"
m session send "$sid" "what now?" >/dev/null
m session show "$sid" --json > "$root/show1.json" || fail "session show failed"
card=$(python3 -I - "$root/show1.json" <<'PY'
import json, sys
msgs = json.load(open(sys.argv[1]))["session"]["messages"]
cards = [m for m in msgs if m["kind"] == "choices"]
assert len(cards) == 1, f"want one choices row, got {len(cards)}: {msgs}"
meta = cards[0]["meta"]
opts = meta["options"]
assert 2 <= len(opts) <= 4, f"options: {opts}"
assert all(o["label"] for o in opts), opts
assert isinstance(meta["recommended"], int) and 0 <= meta["recommended"] < len(opts), meta
assert meta["question"] == "Which way?", meta
assert "2. Right (recommended)" in cards[0]["text"], cards[0]["text"]
print(cards[0]["id"])
PY
) || fail "the choices row is wrong"
echo "   choices row #$card: 3 options, option 2 recommended"

echo "== 2. the answer names the card; the next turn suggests a reply"
m session send "$sid" "Right" --answers "$card" >/dev/null || fail "the answer was refused"
m session show "$sid" --json > "$root/show2.json" || fail "session show failed"
python3 -I - "$root/show2.json" "$card" <<'PY' || fail "the answer or the suggestion is wrong"
import json, sys
msgs = json.load(open(sys.argv[1]))["session"]["messages"]
card = int(sys.argv[2])
ans = [m for m in msgs if m["kind"] == "owner" and m["text"] == "Right"]
assert ans and ans[0]["meta"].get("answers") == card, ans
sug = [m for m in msgs if m["kind"] == "suggestion"]
assert len(sug) == 1 and sug[0]["meta"]["text"] == "Thanks, carry on.", sug
PY
echo "   the answer names #$card and a suggestion row is stored"
echo "s2306 exit test passed"
