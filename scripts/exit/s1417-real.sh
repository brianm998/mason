#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1417-real: a real masond, started with `[telemetry]` pointed at a local OTLP/HTTP sink,
# exports one task's trace to it. The agent is the scripted stand-in (fake-claude) and the
# repository is local; nothing leaves the machine. Skipped by the exit runner for its name.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s1417.XXXXXX); daemon=""; sink=""
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  [ -n "$sink" ] && kill -9 "$sink" 2>/dev/null || true
  for f in "$root"/d/h/*/host.kv; do
    [ -e "$f" ] || continue
    hp=$(sed -n "s/^host_pid=//p" "$f"); cp=$(sed -n "s/^child_pid=//p" "$f"); if [ -n "$hp" ] && ps -o command= -p "$hp" 2>/dev/null | grep -qF "step-host --dir $(dirname "$f")"; then kill -9 "-$cp" 2>/dev/null || true; kill -9 "$hp" 2>/dev/null || true; fi  # only a live step host: a stale pid may belong to someone else now
  done
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=${CARGO_TARGET_DIR:-target}/debug
case $bin in /*) ;; *) bin=$PWD/$bin ;; esac
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }

# The sink: every request's path and body, one JSON line each. In its own directory, run
# isolated, so nothing beside it is imported.
mkdir "$root/sink"
cat > "$root/sink/sink.py" <<'PY'
import http.server, json, sys
out, port_file = sys.argv[1], sys.argv[2]
class H(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        with open(out, "a") as f:
            f.write(json.dumps({"path": self.path, "body": body}) + "\n")
        self.send_response(200)
        self.send_header("Content-Length", "0")
        self.end_headers()
    def log_message(self, *a):
        pass
s = http.server.HTTPServer(("127.0.0.1", 0), H)
with open(port_file, "w") as f:
    f.write(str(s.server_address[1]))
s.serve_forever()
PY
python3 -I "$root/sink/sink.py" "$root/otlp.jsonl" "$root/port" &
sink=$!
for _ in $(seq 300); do [ -s "$root/port" ] && break; sleep 0.1; done
port=$(cat "$root/port")

git init -q --bare -b main "$root/origin.git"
git clone -q "$root/origin.git" "$root/repo" 2>/dev/null
git -C "$root/repo" checkout -q -b main
echo scratch > "$root/repo/README"
git -C "$root/repo" add -A
git -C "$root/repo" -c user.name=t -c user.email=t@t commit -qm init
git -C "$root/repo" push -q origin main
git -C "$root/repo" checkout -q -b owner-work
cat > "$root/script.json" <<JSON
{"steps": {"develop": [[
  {"sh": "env > $root/agent-env; echo hi > hello.txt; git add -A; git -c user.name=t -c user.email=t@t commit -qm hello"},
  {"call": {"tool": "submit_change", "args": {"summary": "hello", "head": "\$HEAD"}}}
]]}}
JSON
mkdir -p "$root/c/projects"
cat > "$root/c/daemon.toml" <<TOML
[telemetry]
otlp_endpoint = "http://127.0.0.1:$port"
TOML
cat > "$root/c/projects/scratch.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "true"
claude_bin = "$bin/fake-claude"
[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML
"$bin/masond" --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 \
  --port 0 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || exit 1
m task add "say hello" --project scratch --explored --body "x" >/dev/null
task=$(m task list | sed -n 's/^#\([0-9]*\) .*say hello.*/\1/p')
[ -n "$task" ]

# The task's own span is the last to arrive: it ends when the task lands.
end=$((SECONDS + ${LAND_WAIT:-300}))
until grep -q "\"task #$task\"" "$root/otlp.jsonl" 2>/dev/null; do
  [ $SECONDS -lt $end ] || { echo "no task span arrived" >&2; m task show "$task" >&2 || true; tail -30 "$root/masond.log" >&2; exit 1; }
  sleep 0.3
done
cat > "$root/sink/check.py" <<'PY'
import json, sys
log, env, number = sys.argv[1], sys.argv[2], sys.argv[3]
spans, metrics = [], set()
for line in open(log):
    r = json.loads(line)
    if r["path"] == "/v1/traces":
        spans += r["body"]["resourceSpans"][0]["scopeSpans"][0]["spans"]
    elif r["path"] == "/v1/metrics":
        metrics |= {m["name"] for m in r["body"]["resourceMetrics"][0]["scopeMetrics"][0]["metrics"]}
def attr(s, k):
    for a in s["attributes"]:
        if a["key"] == k:
            return a["value"].get("stringValue", a["value"].get("intValue"))
mine = [s for s in spans if attr(s, "mason.task") == number]
task = [s for s in mine if attr(s, "mason.kind") == "task"]
steps = [s for s in mine if attr(s, "mason.kind") == "step"]
assert len(task) == 1 and attr(task[0], "mason.outcome") == "landed", task
assert len({s["traceId"] for s in mine}) == 1, mine
assert steps and all(s["parentSpanId"] == task[0]["spanId"] for s in steps), steps
develop = [s for s in steps if attr(s, "mason.category") == "developing"][0]
told = dict(l.rstrip("\n").split("=", 1) for l in open(env) if "=" in l)
assert told["TRACEPARENT"] == "00-%s-%s-01" % (develop["traceId"], develop["spanId"]), told.get("TRACEPARENT")
assert told["CLAUDE_CODE_ENABLE_TELEMETRY"] == "1"
assert "mason.slots.used" in metrics, metrics
for s in sorted(mine, key=lambda s: int(s["startTimeUnixNano"])):
    ms = (int(s["endTimeUnixNano"]) - int(s["startTimeUnixNano"])) // 1000000
    print("   %-8s %-28s %6d ms" % (attr(s, "mason.kind"), s["name"], ms))
print("   trace %s; metrics: %s" % (task[0]["traceId"], ", ".join(sorted(metrics))))
PY
python3 -I "$root/sink/check.py" "$root/otlp.jsonl" "$root/agent-env" "$task"
m digest --days 1 | grep "Tokens per landed task: [0-9]"
echo "RESULT s1417-real: one task's trace reached the local OTLP sink"
