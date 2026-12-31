#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1644 exit test: a model server hosted on a node. Two real daemons on loopback, a coordinator
# and a node, the scripted agent (fake-claude) and a loopback stand-in for an Ollama server.
#  1. The node reports the server in its status (up, the model, the loaded model).
#  2. A task lands on the account `hosted` (`node = "studio"`): the session was pointed at the
#     node's address and the stand-in's port.
#  3. While the session runs, the node's job capacity is reduced to `jobs_while_loaded`; once
#     it has ended the capacity is back.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s1644.XXXXXX); daemon=""; node=""; server=""
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  [ -n "$node" ] && kill -9 "$node" 2>/dev/null || true
  [ -n "$server" ] && kill -9 "$server" 2>/dev/null || true
  for hd in "$root"/d/h "$root"/nd/h; do target/debug/step-host-ctl reap "$hd" >/dev/null 2>&1 || true; done
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=$PWD/target/debug
. scripts/lib/test-config.sh
owner=${USER:-owner}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
mn() { "$bin/mason" --data-dir "$root/nd" --config-dir "$root/nc" "$@"; }
jf() {  # FILTER: a python expression over the parsed document `j` on stdin
  python3 -I -c 'import json,sys; j=json.load(sys.stdin); print(eval(sys.argv[1]))' "$1"
}
state_of() { m task show "$1" --json 2>/dev/null | sed -n 's/^  "state": "\(.*\)",$/\1/p'; }
fail() { echo "FAILED: $*" >&2; set +e; m task show 0 >&2 2>&1; m node list >&2 2>&1; tail -30 "$root/masond.log" >&2; tail -30 "$root/node.log" >&2; exit 1; }
export MASON_NO_MDNS=1
# What the coordinator's list says of the node's job capacity.
maxjobs() { m node list --json 2>/dev/null | jf "[n for n in j['nodes'] if n['name']=='studio'][0]['jobs']['max']" 2>/dev/null || echo "?"; }
wait_max() {  # N SECONDS
  local end=$((SECONDS + $2))
  until [ "$(maxjobs)" = "$1" ]; do
    [ $SECONDS -lt $end ] || fail "the node's job capacity is $(maxjobs), not $1"
    sleep 0.2
  done
}

echo "== setup: a repository, a stand-in model server, a coordinator and a node"
mkdir -p "$root/c/projects" "$root/nc" "$root/nd"
git init -q --bare -b main "$root/origin.git"
git clone -q "$root/origin.git" "$root/repo" 2>/dev/null
git -C "$root/repo" checkout -q -b main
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
printf 'mode = "direct"\n' > "$root/repo/.mason/landing.toml"
echo scratch > "$root/repo/README"
git -C "$root/repo" add -A
git -C "$root/repo" -c user.name=t -c user.email=t@t commit -qm base
git -C "$root/repo" push -q origin main

cat > "$root/standin.py" <<'PY'
# SPDX-License-Identifier: GPL-3.0-or-later
import http.server
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        bodies = {"/api/tags": b'{"models":[{"name":"qwen3-coder:30b"}]}',
                  "/api/ps": b'{"models":[{"name":"qwen3-coder:30b"}]}'}
        body = bodies.get(self.path, b"{}")
        self.send_response(200 if self.path in bodies else 404)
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
mport=$(cat "$root/port")

# The scripted agent: while its session runs it waits for the node's capacity to drop, and says
# what it saw and which address it was pointed at.
cat > "$root/during.sh" <<SH
for i in \$(seq 1 300); do
  v=\$("$bin/mason" --data-dir "$root/d" --config-dir "$root/c" node list --json 2>/dev/null | python3 -I -c "import json,sys; j=json.load(sys.stdin); print([n for n in j['nodes'] if n['name']=='studio'][0]['jobs']['max'])" 2>/dev/null)
  [ "\$v" = 1 ] && break
  sleep 0.2
done
echo "\$v" > "$root/during.txt"
printf '%s' "\$ANTHROPIC_BASE_URL" > "$root/url.txt"
f=\$(basename \$(dirname \$PWD))-\$(basename \$PWD).txt; echo x > \$f; git add -A
git -c user.name=t -c user.email=t@t commit -qm work
SH
cat > "$root/script.json" <<JSON
{"steps": {"develop": [[
  {"sh": "sh $root/during.sh"},
  {"call": {"tool": "submit_change", "args": {"summary": "done", "head": "\$HEAD"}}}
]]}}
JSON
cat > "$root/c/projects/scratch.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "true"
claude_bin = "$bin/fake-claude"
account = "hosted"

[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML
cat > "$root/c/providers.toml" <<'TOML'
# SPDX-License-Identifier: GPL-3.0-or-later
[provider.hosted]
adapter = "claude"
billing = "free"
node = "studio"
co_author = "Qwen3-Coder <noreply@qwen.ai>"
TOML
# The same table on both sides: the coordinator resolves the account and sizes the node's jobs
# from it, the node reports its server from it.
llm="[nodes.studio.llm]
server = \"ollama\"
port = $mport
model = \"qwen3-coder:30b\"
memory_gb = 19
jobs_while_loaded = 1"
# Not about disk limits: the node is told to ask for no free space.
printf '[nodes.default]\nmin_disk_free_gb = 0\nmin_other_disk_free_gb = 0\n[nodes.studio]\nmax_jobs = 4\n%s\n' "$llm" > "$root/c/daemon.toml"
printf '[node]\nserve = true\nport = 0\nbind = ["127.0.0.1"]\n%s\n' "$llm" > "$root/nc/daemon.toml"

echo 0 > "$root/cpu"
MASON_NODE_ALLOW_UNSIGNED=1 MASON_TEST_CONFIG="$(test_config cpu_file="$root/cpu")" \
  MASON_NODE_TOOLCHAINS='{"rust":["1.96.0"],"xcode":[],"java":[]}' \
  "$bin/masond" --port 0 --data-dir "$root/nd" --config-dir "$root/nc" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/node.log" &
node=$!
MASON_NODE_POLL_MS=50 MASON_TEST_CONFIG="$(test_config cpu_file="$root/cpu")" \
  "$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --max-concurrent 1 --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || exit 1
daemon_wait "$node" "$root/node.log" mn node status || exit 1
code=$(mn node pair-code --json)
m node add --host "127.0.0.1:$(echo "$code" | jf "j['port']")" --fp "$(echo "$code" | jf "j['fingerprint']")" \
  --code "$(echo "$code" | jf "j['code']")" --name studio >/dev/null || fail "pairing"
mn node accept on >/dev/null || fail "accept on"
m node use on >/dev/null || fail "node use on"

echo "== 1. the node reports its model server"
wait_max 4 60
end=$((SECONDS + 60))
until [ "$(m node list --json | jf "[n for n in j['nodes'] if n['name']=='studio'][0]['llm']['up']" 2>/dev/null)" = True ]; do
  [ $SECONDS -lt $end ] || fail "the node does not report its model server as up"
  sleep 0.3
done
[ "$(m node list --json | jf "[n for n in j['nodes'] if n['name']=='studio'][0]['llm']['model']")" = "qwen3-coder:30b" ] || fail "the node reports another model"
[ "$(m node list --json | jf "[n for n in j['nodes'] if n['name']=='studio'][0]['llm']['loaded']")" = "['qwen3-coder:30b']" ] || fail "the node does not report the loaded model"
echo "   up, qwen3-coder:30b loaded, job capacity $(maxjobs)"

echo "== 2. a task lands on the node-hosted account; capacity is reduced during the session"
m task add "On the node's model" --project scratch --body "x" >/dev/null
end=$((SECONDS + 120))
until [ "$(state_of 0)" = landed ]; do
  [ $SECONDS -lt $end ] || fail "the task did not land"
  sleep 0.2
done
[ "$(cat "$root/during.txt")" = 1 ] || fail "the node's job capacity during the session was '$(cat "$root/during.txt")', not 1"
[ "$(cat "$root/url.txt")" = "http://127.0.0.1:$mport" ] || fail "the session was pointed at '$(cat "$root/url.txt")'"
echo "   landed; capacity during the session was 1; the session was pointed at $(cat "$root/url.txt")"

echo "== 3. the session is over: capacity is back"
wait_max 4 60
echo "   capacity is back to $(maxjobs)"
echo "s1644 exit test passed"
