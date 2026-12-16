#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2242 exit test (task 2192): `mason llm routing` on a scratch daemon prints the default
# `preferred-always`, sets and reads back each mode, and refuses an invalid value.
set -euo pipefail
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2242.md

echo "== 1. the rules"
cargo test -q -p mason-daemon --lib -- proxy:: providers::

echo "== 2. a scratch daemon"
root=$(mktemp -d /tmp/mason-s2242.XXXXXX); daemon=""
cleanup() { [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true; rm -rf "$root"; }
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config -p mason-daemon -p mason-pipeline --bins
bin=$PWD/target/debug
mkdir -p "$root/d" "$root/c"
export MASON_NO_MDNS=1
"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --sweep-ms 3600000 2>>"$root/masond.log" &
daemon=$!
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
until m status >/dev/null 2>&1; do
  kill -0 "$daemon" 2>/dev/null || { cat "$root/masond.log" >&2; exit 1; }
  sleep 0.1
done
[ "$(m llm routing)" = "preferred-always" ]
for mode in preferred-normally preferred balanced preferred-always; do
  m llm routing "$mode" >/dev/null
  [ "$(m llm routing)" = "$mode" ]
  echo "   $mode"
done
if m llm routing fastest >/dev/null 2>&1; then
  echo "an invalid mode was accepted" >&2
  exit 1
fi
[ "$(m llm routing)" = "preferred-always" ]
echo "s2242 exit test passed"
