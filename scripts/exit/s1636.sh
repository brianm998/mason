#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Local model account (s1636): a real masond, the scripted agent (fake-claude) and a loopback
# stand-in for an Ollama server.
#  1. A task lands on a `server = "ollama"` account; the session was pointed at the stand-in
#     (ANTHROPIC_BASE_URL without /v1, a placeholder token, no inherited API key).
#  2. With the stand-in stopped, the next task waits: the account is held as an outage.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s1636.XXXXXX); daemon=""; server=""
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  [ -n "$server" ] && kill -9 "$server" 2>/dev/null || true
  for hd in "$root"/d/h; do target/debug/step-host-ctl reap "$hd" >/dev/null 2>&1; done
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=target/debug
owner=${USER:-owner}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
fail() { echo "FAILED: $*" >&2; m task list >&2 2>&1 || echo "(task list failed)" >&2; tail -20 "$root/masond.log" >&2 || echo "(no daemon log)" >&2; exit 1; }
state_of() { m task show "$1" --json 2>/dev/null | sed -n 's/^  "state": "\(.*\)",$/\1/p'; }
wait_state() {  # TASK STATE SECONDS
  local end=$((SECONDS + $3))
  until [ "$(state_of "$1")" = "$2" ]; do
    [ $SECONDS -lt $end ] || { m task show "$1" >&2 || echo "(task show failed)" >&2; fail "timed out waiting for task $1 to be $2"; }
    sleep 0.2
  done
}
add() { m task add "$2" --project "$1" --body "do it" | sed -n 's/^Filed task #\([0-9]*\) .*/\1/p'; }
ci="git -c user.name=t -c user.email=t@t"

echo "== setup: a bare origin, a one-agent-step pipeline, a scripted agent that records its environment"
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
cat > "$root/script.json" <<JSON
{"steps": {"develop": [[
  {"sh": "printf '%s|%s|%s' \"\$ANTHROPIC_BASE_URL\" \"\$ANTHROPIC_AUTH_TOKEN\" \"\$ANTHROPIC_API_KEY\" > $root/env.txt"},
  {"sh": "f=\$(basename \$(dirname \$PWD))-\$(basename \$PWD).txt; echo x > \$f; git add -A; git -c user.name=t -c user.email=t@t commit -qm work"},
  {"call": {"tool": "submit_change", "args": {"summary": "done", "head": "\$HEAD"}}}
]]}}
JSON

echo "== 1. a stand-in Ollama on loopback, and a task on the local account"
cat > "$root/standin.py" <<'PY'
# SPDX-License-Identifier: GPL-3.0-or-later
import http.server, sys
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = b'{"models":[{"name":"qwen3-coder:30b"}]}' if self.path == "/api/tags" else b"{}"
        self.send_response(200 if self.path == "/api/tags" else 404)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def log_message(self, *a): pass
s = http.server.HTTPServer(("127.0.0.1", 0), H)
print(s.server_address[1], flush=True)
s.serve_forever()
PY
python3 -I "$root/standin.py" > "$root/port" &
server=$!
until [ -s "$root/port" ]; do kill -0 "$server" || fail "the stand-in server did not start"; sleep 0.1; done
port=$(cat "$root/port")
cat > "$root/c/providers.toml" <<TOML
# SPDX-License-Identifier: GPL-3.0-or-later
[provider.local]
adapter = "claude"
billing = "free"
server = "ollama"
endpoint = "http://127.0.0.1:$port/v1"
model = "qwen3-coder:30b"
co_author = "Qwen3-Coder <noreply@qwen.ai>"
TOML
cat > "$root/c/projects/p1.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "true"
claude_bin = "$PWD/$bin/fake-claude"
account = "local"
[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML
# Its own port: a masond may already run on this machine.
dport=$(python3 -I -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
printf '[daemon]\nport = %s\n' "$dport" > "$root/c/daemon.toml"
ANTHROPIC_API_KEY=inherited-key "$bin/masond" --data-dir "$root/d" --config-dir "$root/c" --max-concurrent 1 --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || exit 1
t1=$(add p1 "on the local model")
wait_state "$t1" landed 90
got=$(cat "$root/env.txt")
[ "$got" = "http://127.0.0.1:$port|mason-local|" ] || fail "the session saw '$got'"
echo "   landed; the session saw $got"

echo "== 2. the stand-in stops: the next task waits on an outage hold"
kill -9 "$server"; wait "$server" 2>/dev/null || true; server=""
t2=$(add p1 "while the model is down")
end=$((SECONDS + 60))
until m task show "$t2" 2>&1 | grep -q 'not available'; do
  [ $SECONDS -lt $end ] || { m task show "$t2" >&2 || true; fail "task $t2 does not wait on the local model"; }
  sleep 0.3
done
[ "$(state_of "$t2")" != landed ] || fail "task $t2 landed with the model down"
echo "   task $t2 waits: $(m task show "$t2" 2>&1 | grep -m1 'not available')"
echo "s1636 exit test passed"
