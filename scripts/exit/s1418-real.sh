#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Crash intake (s1418) with a real masond and a fake Sentry that listens on loopback and
# serves one new issue. The daemon files exactly one proposed task, with the stack, the
# release and the suspect commit, and files no second one on later looks.
# Nothing here needs the network or a real Sentry.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s1418.XXXXXX); daemon=""; sentry=""
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  [ -n "$sentry" ] && kill -9 "$sentry" 2>/dev/null || true
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=target/debug
owner=${USER:-owner}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
fail() { echo "FAILED: $*" >&2; set +e; m task list >&2; cat "$root/sentry.log" >&2; tail -20 "$root/masond.log" >&2; exit 1; }
tasks() { m task list | awk '/^#/ { n++ } END { print n + 0 }'; }
looks() { awk '/is%3Anew/ { n++ } END { print n + 0 }' "$root/sentry.log"; }

echo "== setup: a repository with two tagged releases, and a fake Sentry with one new issue"
mkdir -p "$root/c/projects" "$root/repo/app"
git init -q -b main "$root/repo"
commit() { git -C "$root/repo" add -A; git -C "$root/repo" -c user.name=t -c user.email=t@t commit -qm "$1"; }
echo one > "$root/repo/app/Cart.swift"; commit "first release"
git -C "$root/repo" tag v1.0
echo two > "$root/repo/app/Cart.swift"; commit "rework the cart total"
git -C "$root/repo" tag v2.0
: > "$root/sentry.log"
python3 -I - "$root" > "$root/sentry.out" 2>&1 <<'PY' &
import json, os, sys
from http.server import BaseHTTPRequestHandler, HTTPServer

root = sys.argv[1]
ISSUE = {"id": "41", "title": "Fatal error: unexpected nil", "culprit": "Cart.total",
         "count": "5", "permalink": "https://sentry.example/issues/41/"}
FRAME = {"filename": "Cart.swift", "function": "Cart.total()", "lineNo": 41, "inApp": True}
THROWN = {"type": "NilError", "value": "unexpected nil", "stacktrace": {"frames": [FRAME]}}
EVENT = {"release": {"version": "shop@2.0"},
         "entries": [{"type": "exception", "data": {"values": [THROWN]}}]}
RELEASES = [{"version": "shop@2.0", "dateCreated": "2026-02-01T00:00:00Z"},
            {"version": "shop@1.0", "dateCreated": "2026-01-01T00:00:00Z"}]


class Fake(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.headers.get("Authorization") != "Bearer fake-sentry-token":
            status, body = 401, {}
        elif self.path.startswith("/api/0/projects/acme/shop/issues/"):
            status, body = 200, [ISSUE] if "is%3Anew" in self.path else []
        elif self.path == "/api/0/organizations/acme/issues/41/events/latest/":
            status, body = 200, EVENT
        elif self.path.startswith("/api/0/projects/acme/shop/releases/"):
            status, body = 200, RELEASES
        else:
            status, body = 404, {}
        with open(os.path.join(root, "sentry.log"), "a") as log:
            log.write("%d %s\n" % (status, self.path))
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *args):
        pass


# Not HTTPServer's own bind: it looks up the host's name, which can be slow.
class Loopback(HTTPServer):
    def server_bind(self):
        self.socket.bind(self.server_address)
        self.server_address = self.socket.getsockname()


server = Loopback(("127.0.0.1", 0), Fake)
with open(os.path.join(root, "port.tmp"), "w") as f:
    f.write(str(server.server_address[1]))
os.rename(os.path.join(root, "port.tmp"), os.path.join(root, "port"))
server.serve_forever()
PY
sentry=$!
until [ -s "$root/port" ]; do kill -0 "$sentry" || { cat "$root/sentry.out" >&2; exit 1; }; sleep 0.05; done
port=$(cat "$root/port")
cat > "$root/c/projects/proj.toml" <<TOML
path = "$root/repo"
base = "main"
test = "true"

[services.crash]
kind = "sentry"
api = "http://127.0.0.1:$port"
org = "acme"
project = "shop"
token = "env:FAKE_SENTRY_TOKEN"
poll_s = 1
TOML
export FAKE_SENTRY_TOKEN=fake-sentry-token
"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --max-concurrent 0 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || exit 1

echo "== 1. the new issue becomes one proposed task"
end=$((SECONDS + 60))
until [ "$(tasks)" -ge 1 ]; do
  [ $SECONDS -lt $end ] || fail "no task for the new issue"
  sleep 0.3
done
[ "$(tasks)" = 1 ] || fail "$(tasks) tasks for one issue"
id=$(m task list | awk '/^#/ { sub(/^#/, "", $1); print $1; exit }')
shown=$(m task show "$id" --json)
has() { case $shown in *"$1"*) ;; *) fail "task #$id has no '$1': $shown" ;; esac; }
has '"state": "proposed"'
has 'Crash (new): Fatal error: unexpected nil'
has 'Cart.total() (Cart.swift:41)'
has 'Release: shop@2.0'
has 'Previous release: shop@1.0'
has 'rework the cart total (changes a file in the stack: app/Cart.swift)'

echo "== 2. later looks file nothing more"
seen=$(looks)
end=$((SECONDS + 60))
until [ "$(looks)" -ge $((seen + 2)) ]; do
  [ $SECONDS -lt $end ] || fail "the service was not looked at again"
  sleep 0.3
done
[ "$(tasks)" = 1 ] || fail "a second task was filed: $(tasks)"
echo "ok: one proposed task for one new issue, and no more"
echo "RESULT s1418-real: one crash issue became one proposed task and no more"
