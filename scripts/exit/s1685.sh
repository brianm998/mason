#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Swift Instructions dialog (s1685, task 1624): builds the Swift package, runs the MonitorCore
# Instructions tests, then `monitor-tool instructions` drives a real masond whose scripted agent
# asks a card with owner steps and, in the steps chat, revises them: open the dialog, tick, write,
# follow the revision, send; the daemon's decisions.txt must carry the steps_run note.
# The offscreen dialog snapshot (MonitorUITests) is the monitor-swift job's. macOS only.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
[ "$(uname)" = Darwin ] && [ -z "${MASON_SKIP_SWIFT:-}" ] && command -v swift >/dev/null \
  || { echo "s1685 SKIP: needs macOS and Swift"; exit 0; }
root=$(mktemp -d /tmp/mason-s1685.XXXXXX); daemon=""
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  [ -x target/debug/step-host-ctl ] && target/debug/step-host-ctl reap "$root/d/h" >/dev/null 2>&1 || true
  rm -rf "$root"
}
trap cleanup EXIT
fail() { echo "FAILED: $*" >&2; tail -20 "$root/masond.log" >&2 || echo "(no daemon log)" >&2; exit 1; }

cargo build -q --features mason-daemon/test-config --workspace --bins
bin=$PWD/target/debug
owner=${USER:-owner}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
ci="git -c user.name=t -c user.email=t@t"

echo "== 1. the MonitorCore Instructions tests"
(cd clients/swift && swift build -q --product monitor-tool && swift test --filter 'InstructionsTests')

echo "== 2. a real masond with a scripted agent that asks a card with steps"
git init -q --bare -b main "$root/origin.git"
git clone -q "$root/origin.git" "$root/repo" 2>/dev/null
git -C "$root/repo" checkout -q -b main
echo scratch > "$root/repo/README"
(cd "$root/repo" && git add -A && $ci commit -qm base && git push -q origin main)
mkdir -p "$root/c/projects"
cat > "$root/script.json" <<'JSON'
{"steps": {
  "explore": [[{"call": {"tool": "submit_plan", "args": {"summary": "add hello.txt", "files": ["hello.txt"], "approach": "write the file", "acceptance_criteria": ["hello.txt exists"]}}}]],
  "develop": [
    [{"call": {"tool": "ask", "args": {
      "ask": "How should the relay be fixed?", "why": "Only the owner can reach the keychain.",
      "options": [
        {"label": "Restart the relay and unlock the keychain", "recommended": true,
         "owner_steps": [
           {"host": "coordinator", "run": "security unlock-keychain login.keychain", "why": "the relay needs it", "expect": "no output"},
           {"host": "any", "run": "launchctl kickstart -k gui/501/relay", "why": "restart", "expect": "prints ok"}]},
        {"label": "Leave the relay down"}],
      "evidence": ["relay log: keychain locked"]}}}],
    [{"sh": "echo hello > hello.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm 'add hello'"},
     {"call": {"tool": "submit_change", "args": {"summary": "added hello.txt", "head": "$HEAD"}}}]
  ],
  "steps": [[{"call": {"tool": "revise_steps", "args": {
    "option": 1, "why": "the file is login.keychain-db here",
    "steps": [
      {"host": "coordinator", "run": "security unlock-keychain login.keychain-db", "why": "the relay needs it", "expect": "no output"},
      {"host": "any", "run": "launchctl kickstart -k gui/501/relay", "why": "restart", "expect": "prints ok"}]}}}]]
}}
JSON
cat > "$root/c/providers.toml" <<'TOML'
# SPDX-License-Identifier: GPL-3.0-or-later
[provider.alpha]
adapter = "claude"
billing = "free"
TOML
cat > "$root/c/projects/p1.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "true"
claude_bin = "$bin/fake-claude"
account = "alpha"
[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML
dport=$(python3 -I -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
printf '[daemon]\nport = %s\n' "$dport" > "$root/c/daemon.toml"
"$bin/masond" --data-dir "$root/d" --config-dir "$root/c" --max-concurrent 1 --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
until m status >/dev/null 2>&1; do kill -0 "$daemon" || { cat "$root/masond.log" >&2; exit 1; }; sleep 0.1; done
t=$(m task add "Needs steps" --project p1 --body "Fix the relay; ask the owner." | sed -n 's/^Filed task #\([0-9]*\) .*/\1/p')
[ -n "$t" ] || fail "no task was filed"

echo "== 3. monitor-tool instructions: open, tick, write, revise, send"
out=$(cd clients/swift && MASON_AS="$owner" swift run -q monitor-tool instructions --data-dir "$root/d" --task "$t" --option 1 --say "the keychain file is login.keychain-db") \
  || fail "monitor-tool instructions failed: $out"
echo "$out"
case "$out" in *"[needs you on the coordinator and any machine]"*) ;; *) fail "the option has no needs-you marker";; esac
case "$out" in *"dialog: version 0, 2 steps, done enabled: false"*) ;; *) fail "the dialog did not open at version 0";; esac
case "$out" in *"revised: version 1, 2 steps, previous version 0"*) ;; *) fail "the steps were not revised";; esac
case "$out" in *"ticks carried: pending,done"*) ;; *) fail "the tick of the unchanged step did not carry over";; esac
case "$out" in *"done enabled: true"*) ;; *) fail "Done was not enabled once every step was settled";; esac
case "$out" in *"answered task #$t with steps_run version 1"*) ;; *) fail "the answer was not sent";; esac

echo "== 4. the daemon received steps_run"
notes=$(find "$root/d" -name decisions.txt | head -1)
[ -n "$notes" ] && grep -q "Owner steps run (option 1, version 1" "$notes" || fail "decisions.txt lacks the steps_run note"
grep -q "Owner's note: used the other label" "$notes" || fail "the note on the changed step did not arrive"
echo "s1685 exit test passed"
