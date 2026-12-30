#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# Owner chat and owner steps, the whole path (s1782, task 1626), once with the project's agent on a
# Claude-shaped account and a Codex-shaped one to switch to, then the other way round. A real masond
# with the scripted agents (fake-claude, fake-codex) and a registered node:
#  1. a develop step asks a card whose recommended option has two steps on the node;
#  2. `monitor-tool instructions` opens the Instructions dialog's model, ticks the second step,
#     writes in the steps chat, sees live partial text (where the adapter streams it) and the
#     agent's `revise_steps` revision of the first step, with the tick carried over;
#  3. it stops the running turn and sends again, then switches the chat's account to the other
#     provider and sends: the new agent's prompt holds the transcript (and the revised steps);
#  4. it sends Done with `steps_run`; the waiting agent's resume note names the revised version and
#     each step's state.
# The steps chat's transcript JSON is recorded and read by the Compose core test RecordedFlowTest,
# since Compose has no driver of its own. The Swift part is macOS only; nothing is drawn on screen.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
[ "$(uname)" = Darwin ] && [ -z "${MASON_SKIP_SWIFT:-}" ] && command -v swift >/dev/null \
  || { echo "s1782 SKIP: needs macOS and Swift"; exit 0; }
base=$(mktemp -d /tmp/mason-s1782.XXXXXX); daemon=""; root=""
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  [ -x target/debug/step-host-ctl ] && [ -n "$root" ] && target/debug/step-host-ctl reap "$root/d/h" >/dev/null 2>&1 || true
  rm -rf "$base"
}
trap cleanup EXIT
fail() { echo "FAILED: $*" >&2; tail -20 "$root/masond.log" >&2 || echo "(no daemon log)" >&2; exit 1; }

cargo build -q --features mason-daemon/test-config --workspace --bins
bin=$PWD/target/debug
owner=${USER:-owner}
ci="git -c user.name=t -c user.email=t@t"
(cd clients/swift && swift build -q --product monitor-tool)
mkdir -p "$base/recorded"

# flow FIRST SECOND: the project's agent is the FIRST account's provider; the steps chat starts on
# it and is switched to the SECOND. Accounts: cl (claude adapter), cx (codex adapter).
flow() {
  local first=$1 second=$2 label=$1-then-$2
  local provider=claude; [ "$first" = cl ] || provider=codex
  root=$base/$label; mkdir -p "$root"; daemon=""
  m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
  echo "== $label: a real masond, a registered node and a scripted agent per provider"
  git init -q --bare -b main "$root/origin.git"
  git clone -q "$root/origin.git" "$root/repo" 2>/dev/null
  git -C "$root/repo" checkout -q -b main
  echo scratch > "$root/repo/README"
  (cd "$root/repo" && git add -A && $ci commit -qm base && git push -q origin main)
  mkdir -p "$root/c/projects"
  # One script for the first provider (each fake counts its own turns). The develop step runs on
  # the FIRST account only. In the steps chat, its turn 1 streams some text, revises the first
  # step, then hangs until the owner stops it; turn 2 answers after the stop.
  cat > "$root/script.json" <<JSON
{"steps": {
  "explore": [[{"call": {"tool": "submit_plan", "args": {"summary": "add hello.txt", "files": ["hello.txt"], "approach": "write the file", "acceptance_criteria": ["hello.txt exists"]}}}]],
  "develop": [
    [{"call": {"tool": "ask", "args": {
      "ask": "How should the relay on marmot be fixed?", "why": "Only the owner can reach the keychain on that machine.",
      "options": [
        {"label": "Restart the relay on marmot and unlock the keychain", "recommended": true,
         "owner_steps": [
           {"host": "marmot", "dir": "/tmp", "run": "security unlock-keychain login.keychain", "why": "the relay needs it", "expect": "no output"},
           {"host": "marmot", "dir": "/tmp", "run": "launchctl kickstart -k gui/501/relay", "why": "restart", "expect": "prints ok"}]},
        {"label": "Leave the relay down"}],
      "evidence": ["relay log: keychain locked"]}}}],
    [{"sh": "echo hello > hello.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm 'add hello'"},
     {"call": {"tool": "submit_change", "args": {"summary": "added hello.txt", "head": "\$HEAD"}}}]
  ],
  "steps": [
    [{"delta": "Checking the keychain file name. "},
     {"call": {"tool": "revise_steps", "args": {
       "option": 1, "why": "the file is login.keychain-db here",
       "steps": [
         {"host": "marmot", "dir": "/tmp", "run": "security unlock-keychain login.keychain-db", "why": "the relay needs it", "expect": "no output"},
         {"host": "marmot", "dir": "/tmp", "run": "launchctl kickstart -k gui/501/relay", "why": "restart", "expect": "prints ok"}]}}},
     {"sleep_ms": 120000}, {"say": "never seen"}],
    [{"say": "Noted: login.keychain-db it is."}]
  ]
}}
JSON
  # The SECOND provider's script: its first turn is the one after the switch; it saves the prompt
  # it was given (a session that has not heard the conversation is handed the transcript).
  python3 -I - "$root/script.json" "$root/script2.json" "$root/prompt" <<'PY'
import json, sys
s = json.load(open(sys.argv[1]))
s["steps"]["steps"] = [[
    {"sh": "printf '%s' \"$FAKE_PROMPT\" > " + sys.argv[3]},
    {"say": "Carried on after the switch."}]]
json.dump(s, open(sys.argv[2], "w"))
PY
  local cl_script=$root/script.json cx_script=$root/script.json
  if [ "$first" = cl ]; then cx_script=$root/script2.json; else cl_script=$root/script2.json; fi
  cat > "$root/c/providers.toml" <<'TOML'
# SPDX-License-Identifier: GPL-3.0-or-later
[provider.cl]
adapter = "claude"
billing = "free"

[provider.cx]
adapter = "codex"
billing = "free"
TOML
  cat > "$root/c/projects/p1.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "true"
claude_bin = "$bin/fake-claude"
codex_bin = "$bin/fake-codex"
account = "$first"
provider = "$provider"
[agent_env]
FAKE_CLAUDE_SCRIPT = "$cl_script"
FAKE_CODEX_SCRIPT = "$cx_script"
TOML
  local dport
  dport=$(python3 -I -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
  printf '[daemon]\nport = %s\n' "$dport" > "$root/c/daemon.toml"
  "$bin/masond" --data-dir "$root/d" --config-dir "$root/c" --max-concurrent 1 --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
  daemon=$!
  daemon_wait "$daemon" "$root/masond.log" m status || exit 1
  # A registered node (a fake one: the steps name it, nothing connects to it).
  python3 -I - "$root/d/store.db" <<'PY'
import sqlite3, sys
db = sqlite3.connect(sys.argv[1])
db.execute("INSERT INTO nodes(nid, name, host, port, fingerprint, paired_at) VALUES ('n1','marmot','127.0.0.1',1,'f',1)")
db.commit()
PY
  local t
  t=$(m task add "Needs steps" --project p1 --body "Fix the relay; ask the owner." | sed -n 's/^Filed task #\([0-9]*\) .*/\1/p')
  [ -n "$t" ] || fail "no task was filed"

  echo "== $label: monitor-tool: open the dialog, tick, write, partial text, revision, stop, switch, Done"
  local partial=""; [ "$first" = cl ] && partial="--expect-partial"
  local out
  out=$(cd clients/swift && MASON_AS="$owner" swift run -q monitor-tool instructions --data-dir "$root/d" --task "$t" --option 1 \
    --say "the keychain file is login.keychain-db" --switch-account "$second" $partial \
    --say-again "go on" --say-after "continue from where you were") || fail "monitor-tool instructions failed: $out"
  echo "$out"
  case "$out" in *"[needs you on marmot]"*) ;; *) fail "the option has no needs-you marker";; esac
  case "$out" in *"dialog: version 0, 2 steps, done enabled: false"*) ;; *) fail "the dialog did not open at version 0";; esac
  if [ -n "$partial" ]; then
    case "$out" in *"partial: Checking the keychain file name."*) ;; *) fail "no live partial text";; esac
  else
    case "$out" in *"partial: none"*) ;; *) fail "the Codex-shaped turn was not seen working";; esac
  fi
  case "$out" in *"revised while working: version 1"*) ;; *) fail "the revision did not arrive while the turn ran";; esac
  case "$out" in *"stopped: the session stays open"*) ;; *) fail "Stop did not keep the session";; esac
  case "$out" in *"agent: Noted: login.keychain-db it is."*) ;; *) fail "no answer after the stop";; esac
  case "$out" in *"switched account: "*" ($second)"*) ;; *) fail "the account was not switched";; esac
  case "$out" in *"transcript kept: yes, notice: true"*) ;; *) fail "the transcript or the settings notice is missing";; esac
  case "$out" in *"agent: Carried on after the switch."*) ;; *) fail "no answer from the other provider";; esac
  case "$out" in *"revised: version 1, 2 steps, previous version 0"*) ;; *) fail "the steps were not revised";; esac
  case "$out" in *"ticks carried: pending,done"*) ;; *) fail "the tick of the unchanged step did not carry over";; esac
  case "$out" in *"answered task #$t with steps_run version 1"*) ;; *) fail "the answer was not sent";; esac

  echo "== $label: the other provider's agent was given the conversation and the revised steps"
  [ -f "$root/prompt" ] || fail "the second provider's agent was never run"
  local needle
  for needle in "taking over a conversation" "Owner: the keychain file is login.keychain-db" \
      "Agent: Noted: login.keychain-db it is." "login.keychain-db" "# The owner writes" "continue from where you were"; do
    grep -qF -- "$needle" "$root/prompt" || fail "the replayed prompt lacks: $needle"
  done

  echo "== $label: the waiting agent's resume note"
  local notes
  notes=$(find "$root/d" -name decisions.txt | head -1)
  [ -n "$notes" ] || fail "no decisions.txt"
  grep -q "Owner steps run (option 1, version 1, revised in steps session #" "$notes" || fail "the note does not name the revised version"
  grep -qF "1. on marmot in /tmp: security unlock-keychain login.keychain-db - changed. Owner's note: used the other label" "$notes" || fail "step 1's state is not in the note"
  grep -qF "2. on marmot in /tmp: launchctl kickstart -k gui/501/relay - done." "$notes" || fail "step 2's state is not in the note"

  # What the Compose client reads: the steps chat's session as the daemon serves it.
  local sid
  sid=$(curl -H "x-mason-secret: $(cat "$root/d/owner.secret")" -s "http://127.0.0.1:$dport/sessions?state=all&task=$t" | python3 -I -c '
import json, sys
print([s["id"] for s in json.load(sys.stdin)["sessions"] if s["kind"] == "steps"][0])')
  curl -H "x-mason-secret: $(cat "$root/d/owner.secret")" -s "http://127.0.0.1:$dport/sessions/$sid" > "$base/recorded/$label.json"
  kill -9 "$daemon" 2>/dev/null || true; daemon=""
}

flow cl cx
flow cx cl

echo "== Compose: its core parses the recorded steps chats"
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && MASON_RECORDED_FLOW="$base/recorded" gradle --no-daemon -q :core:test --tests 'mason.monitor.RecordedFlowTest')
else
  echo "   (no java and gradle here: the Compose core test is the compose job's)"
fi
echo "s1782 exit test passed"
