#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Swift chat view (s1661, task 1623): builds the Swift package, runs the MonitorCore chat tests,
# then `monitor-tool chat` drives a real masond with the scripted agent (fake-claude) the way the
# chat view does: open a task's session, send, queue a message and Stop a slow turn, switch the
# model, send again. The offscreen sheet snapshots (MonitorUITests) are the monitor-swift job's.
# macOS only.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
[ "$(uname)" = Darwin ] && [ -z "${MASON_SKIP_SWIFT:-}" ] && command -v swift >/dev/null \
  || { echo "s1661 SKIP: needs macOS and Swift"; exit 0; }
root=$(mktemp -d /tmp/mason-s1661.XXXXXX); daemon=""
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

echo "== 1. the MonitorCore chat tests"
(cd clients/swift && swift build -q --product monitor-tool && swift test --filter 'ChatTests|OwnerSessionTests')

echo "== 2. a real masond with a scripted agent"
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
  [{"delta": "first "}, {"todo": [{"content": "look", "status": "in_progress"}]}, {"say": "first answer"}],
  [{"sleep_ms": 120000}, {"say": "never seen"}],
  [{"say": "answer after the stop"}],
  [{"say": "answer after the switch"}]
]}}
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
t=$(m task add "Quiet" --project p1 --body "talk about it" --proposed | sed -n 's/^Filed task #\([0-9]*\) .*/\1/p')
[ -n "$t" ] || fail "no task was filed"
mkdir -p "$root/d/w/p1/$t"

echo "== 3. monitor-tool chat: open, send, queue and stop, switch model, send"
out=$(cd clients/swift && MASON_AS="$owner" swift run -q monitor-tool chat --data-dir "$root/d" --task "$t" --model sonnet) \
  || fail "monitor-tool chat failed: $out"
echo "$out"
case "$out" in *"opened session #"*"· claude"*"read-only"*) ;; *) fail "no header line";; esac
case "$out" in *"agent: first answer"*) ;; *) fail "no first answer";; esac
case "$out" in *"kinds: "*"agent"*"plan"*"status"*) ;; *) fail "the transcript lacks plan or status rows";; esac
case "$out" in *"queued: 1"*) ;; *) fail "the message typed during the turn was not queued";; esac
case "$out" in *"stopped: the session stays open"*) ;; *) fail "stop did not keep the session";; esac
case "$out" in *"agent: answer after the stop"*) ;; *) fail "the queued message was not sent after the stop";; esac
case "$out" in *"switched model to sonnet"*) ;; *) fail "no model switch";; esac
case "$out" in *"agent: answer after the switch"*) ;; *) fail "no answer after the switch";; esac
echo "s1661 exit test passed"
