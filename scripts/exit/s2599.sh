#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2599 exit test: a monitor the daemon refuses is told why.
# A real masond (owner secret required). A stand-in for an old monitor opens /ws without the
# secret: 401 whose body says to update the monitor. Another says hello with protocol 0 (with the
# secret): a Welcome, then an error frame that says the monitor is too old and to update it.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2599.XXXXXX); daemon=""
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=target/debug
fail() { echo "FAIL: $*" >&2; tail -20 "$root/masond.log" >&2; exit 1; }
mkdir -p "$root/c/projects"
"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --owner "${USER:-owner}" 2>>"$root/masond.log" &
daemon=$!
end=$((SECONDS + 30))
until [ -f "$root/d/daemon.json" ] && [ -f "$root/d/owner.secret" ]; do
  [ $SECONDS -lt $end ] || fail "masond did not start"; sleep 0.3
done
sleep 1
port=$(python3 -I -c "import json;print(json.load(open('$root/d/daemon.json'))['port'])")

echo "== 1. an upgrade with no secret is refused 401 and says to update the monitor"
python3 -I - "$port" <<'PY' || fail "no-secret refusal"
import socket, sys
port = int(sys.argv[1])
s = socket.create_connection(("127.0.0.1", port), timeout=10)
req = ("GET /ws HTTP/1.1\r\nHost: 127.0.0.1:%d\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
       "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n" % port)
s.sendall(req.encode())
data = b""
while b"\r\n\r\n" not in data:
    data += s.recv(4096)
head, body = data.split(b"\r\n\r\n", 1)
n = 0
for line in head.decode(errors="replace").split("\r\n"):
    if line.lower().startswith("content-length:"):
        n = int(line.split(":", 1)[1])
while len(body) < n:
    body += s.recv(4096)
data = head + b"\r\n\r\n" + body
text = data.decode(errors="replace")
assert text.startswith("HTTP/1.1 401"), text
assert "update the monitor" in text, text
PY

echo "== 2. hello below MIN_PROTOCOL gets an error frame that says the monitor is too old"
secret=$(cat "$root/d/owner.secret")
python3 -I - "$port" "$secret" <<'PY' || fail "old hello"
import socket, sys, os, json, struct
port, secret = int(sys.argv[1]), sys.argv[2]
s = socket.create_connection(("127.0.0.1", port), timeout=10)
req = ("GET /ws HTTP/1.1\r\nHost: 127.0.0.1:%d\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
       "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n"
       "x-mason-secret: %s\r\n\r\n" % (port, secret))
s.sendall(req.encode())
buf = b""
while b"\r\n\r\n" not in buf:
    buf += s.recv(4096)
assert buf.startswith(b"HTTP/1.1 101"), buf
buf = buf.split(b"\r\n\r\n", 1)[1]
payload = json.dumps({"hello": {"protocol": 0, "client": "mason-monitor", "clientVersion": "0d882fdb6"}}).encode()
mask = os.urandom(4)
masked = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
assert len(payload) < 126
s.sendall(bytes([0x81, 0x80 | len(payload)]) + mask + masked)
def frame():
    global buf
    while len(buf) < 2:
        buf += s.recv(4096)
    n = buf[1] & 0x7f
    off = 2
    if n == 126:
        while len(buf) < 4:
            buf += s.recv(4096)
        n = struct.unpack(">H", buf[2:4])[0]
        off = 4
    while len(buf) < off + n:
        buf += s.recv(4096)
    p, buf = buf[off:off + n], buf[off + n:]
    return p.decode()
texts = [frame(), frame()]
assert any("update the monitor" in t for t in texts), texts
PY
echo "PASS s2599"
