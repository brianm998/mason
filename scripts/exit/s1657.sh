#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1657 exit test (#1684): release records survive kill -9.
# The events of a fake build are written into the store through the test support (the
# release_fake example) while no daemon runs. Then:
#  1. masond starts; `mason release show fake/app --last --json` and `release list --json` print
#     the build (odd text and all).
#  2. kill -9 the daemon, start it again: both outputs are byte for byte the same.
#  3. `release show ID --json` equals `show project/train --last` for the newest build.
# Not covered: records written by a running daemon (the writers are later tasks of the series).
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s1657.XXXXXX); daemon=""
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
cargo build -q -p mason-store --example release_fake
bin=target/debug
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
fail() { echo "FAILED: $*" >&2; tail -20 "$root/masond.log" >&2; exit 1; }
start() {
  "$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" \
    --heartbeat-ms 100 --sweep-ms 3600000 2>>"$root/masond.log" &
  daemon=$!
  daemon_wait "$daemon" "$root/masond.log" m status || exit 1
}

mkdir -p "$root/c" "$root/d"
echo "== writing a fake build into the store"
"$bin/examples/release_fake" "$root/d/store.db"

echo "== 1. a started daemon shows the build"
start
m release show fake/app --last --json > "$root/show1.json" || fail "show --last"
m release list --json > "$root/list1.json" || fail "list"
grep -q '"build": 2' "$root/show1.json" || fail "the newest build is not build 2"
grep -q '"outcome": "failed-after-upload"' "$root/show1.json" || fail "no outcome"
grep -q '"visibility": "failed"' "$root/show1.json" || fail "no visibility"
grep -q '"name": "build"' "$root/show1.json" || fail "no steps"
m release list | grep -q "fake/app" || fail "the readable list does not name the train"
echo "   shown"

echo "== 2. kill -9 and restart: the same records"
kill -9 "$daemon"; wait "$daemon" 2>/dev/null || true; daemon=""
start
m release show fake/app --last --json > "$root/show2.json" || fail "show after restart"
m release list --json > "$root/list2.json" || fail "list after restart"
cmp "$root/show1.json" "$root/show2.json" || fail "show --json differs after the restart"
cmp "$root/list1.json" "$root/list2.json" || fail "list --json differs after the restart"
echo "   identical"

echo "== 3. show by id equals show --last"
id=$(python3 -I -c "import json,sys; print(json.load(open(sys.argv[1]))['id'])" "$root/show2.json")
m release show "$id" --json | cmp - "$root/show2.json" || fail "show $id differs from show --last"
m release show fake/nope --last >/dev/null 2>&1 && fail "an unknown train was not refused"
echo "   same"
echo "s1657 OK"
