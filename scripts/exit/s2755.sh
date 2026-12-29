#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2755 exit test: a pairing request is a doorbell. A throwaway masond with LAN on holds a request
# from a phone; Allow over loopback (the owner) answers it with "scan" and no 8-digit code; a
# denied source is refused at once (429) and so is everyone after the owner mutes.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2755.XXXXXX); daemon=""; held=""
e2e_env "$root"
cleanup() {
  [ -n "$held" ] && kill "$held" 2>/dev/null || true
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  rm -rf "$root"
}
trap cleanup EXIT
fail() { echo "FAIL: $*" >&2; [ -f "$root/masond.log" ] && tail -20 "$root/masond.log" >&2; exit 1; }

cargo build -q --features mason-daemon/test-config --workspace --bins
bin=$PWD/target/debug
mkdir -p "$root/c" "$root/d"
"$bin/masond" --data-dir "$root/d" --config-dir "$root/c" --port 0 --lan --lan-port 0 2>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" test -s "$root/d/daemon.json" || fail "masond did not start"
field() { python3 -c 'import json,sys; print(json.load(sys.stdin)[sys.argv[1]])' "$1"; }
port=$(field port < "$root/d/daemon.json")
lan=$(field lan_port < "$root/d/daemon.json")
secret=$(cat "$root/d/owner.secret")
owner() { curl -sS -o "$root/body" -w '%{http_code}' -X POST -H "x-mason-secret: $secret" -H 'Content-Type: application/json' -d "$2" "http://127.0.0.1:$port$1"; }
phone() { curl -sSk -o "$2" -w '%{http_code}' --max-time 30 -X POST -H 'Content-Type: application/json' -d "{\"name\":\"$1\"}" "https://127.0.0.1:$lan/pair/request"; }

# 1. A held request, allowed by the owner: the reply says scan and carries no code.
phone "s2755 phone" "$root/a.json" >"$root/a.status" &
held=$!
allowed=""
for _ in $(seq 1 100); do
  st=$(owner /pair/requests/1/allow '{"role":"viewer"}')
  [ "$st" = 200 ] && { allowed=1; break; }
  sleep 0.1
done
[ -n "$allowed" ] || fail "the request never appeared to allow"
wait "$held"; held=""
[ "$(cat "$root/a.status")" = 200 ] || fail "allowed request answered $(cat "$root/a.status")"
grep -q '"scan":true' "$root/a.json" || fail "no scan in $(cat "$root/a.json")"
grep -q '"allowed":true' "$root/a.json" || fail "no allowed in $(cat "$root/a.json")"
if grep -Eq '[0-9]{8}|"code"' "$root/a.json"; then fail "a code came back: $(cat "$root/a.json")"; fi

# 2. A second request from the same source is denied; the retry is refused at once.
phone "again" "$root/b.json" >"$root/b.status" &
held=$!
denied=""
for _ in $(seq 1 100); do
  st=$(owner /pair/requests/2/deny '{}')
  [ "$st" = 200 ] && { denied=1; break; }
  sleep 0.1
done
[ -n "$denied" ] || fail "the second request never appeared to deny"
wait "$held"; held=""
[ "$(cat "$root/b.status")" = 403 ] || fail "denied request answered $(cat "$root/b.status")"
st=$(phone "retry" "$root/c.json")
[ "$st" = 429 ] || fail "an immediate retry answered $st, not 429"

# 3. Muted: a request is refused at once, whoever asks.
[ "$(owner /pair/requests/mute '{"minutes":60}')" = 200 ] || fail "mute refused: $(cat "$root/body")"
st=$(phone "new client" "$root/d.json")
[ "$st" = 429 ] || fail "a muted request answered $st, not 429"
grep -q paused "$root/d.json" || fail "no pause text in $(cat "$root/d.json")"
echo "s2755 OK"
