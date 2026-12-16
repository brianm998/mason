#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2229 exit test (task 2187): the LLM policy `spending` is now fiscal restraint
# (`fiscal-restraint`). A real masond whose daemon.toml still says `[llm] policy = "spending"`:
#  1. `mason llm policy` prints `fiscal-restraint`.
#  2. `mason llm policy speed`, then `mason llm policy fiscal-restraint`, both succeed and are read
#     back; the kept run-time choice is written as `fiscal-restraint`.
#  3. The old name still works as a set (`mason llm policy spending`) and reads back as the new.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2229.XXXXXX); daemon=""
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config -p mason-daemon -p mason-pipeline --bins
bin=target/debug
owner=${USER:-owner}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
fail() { echo "FAILED: $*" >&2; tail -20 "$root/masond.log" >&2 || echo "(no daemon log)" >&2; exit 1; }

mkdir -p "$root/c/projects" "$root/d"
# Its own port: a masond may already run on this machine.
dport=$(python3 -I -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
printf '[daemon]\nport = %s\n\n[llm]\npolicy = "spending"\n' "$dport" > "$root/c/daemon.toml"
"$bin/masond" --data-dir "$root/d" --config-dir "$root/c" --max-concurrent 1 --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
until m status >/dev/null 2>&1; do kill -0 "$daemon" || { cat "$root/masond.log" >&2; exit 1; }; sleep 0.1; done

echo "== 1. daemon.toml says spending: the policy reads as fiscal-restraint"
got=$(m llm policy) || fail "mason llm policy failed"
[ "$got" = "fiscal-restraint" ] || fail "mason llm policy printed '$got'"
echo "   $got"

echo "== 2. set speed, then fiscal-restraint"
m llm policy speed >/dev/null || fail "mason llm policy speed failed"
got=$(m llm policy); [ "$got" = "speed" ] || fail "after speed it printed '$got'"
m llm policy fiscal-restraint >/dev/null || fail "mason llm policy fiscal-restraint failed"
got=$(m llm policy); [ "$got" = "fiscal-restraint" ] || fail "after fiscal-restraint it printed '$got'"
kept=$(cat "$root/d/llm-policy")
[ "$kept" = "fiscal-restraint" ] || fail "the kept choice is '$kept'"
echo "   speed, then $got (kept as $kept)"

echo "== 3. the old name as a set reads back as the new one"
m llm policy speed >/dev/null || fail "mason llm policy speed failed"
m llm policy spending >/dev/null || fail "mason llm policy spending failed"
got=$(m llm policy); [ "$got" = "fiscal-restraint" ] || fail "after spending it printed '$got'"
if m llm policy fast >/dev/null 2>&1; then fail "mason llm policy fast was accepted"; fi
echo "   spending -> $got; fast refused"
echo "s2229 exit test passed"
