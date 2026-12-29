#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2218 (task 2177): `mason provider reload` applies a hand edit of providers.toml with no restart.
# A bad file fails non-zero with the parser's message and leaves the accounts unchanged.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2218.XXXXXX); daemon=""
e2e_env "$root"
cleanup() { [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true; rm -rf "$root"; }
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=target/debug
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
mkdir -p "$root/c"
printf '[provider.alpha]\nadapter = "claude"\nbilling = "free"\n' > "$root/c/providers.toml"
"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --max-concurrent 1 --heartbeat-ms 100 --sweep-ms 3600000 --owner "${USER:-owner}" 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || exit 1
m provider list | grep -q alpha || { echo "FAILED: alpha missing" >&2; exit 1; }
if m provider list | grep -q beta; then echo "FAILED: beta early" >&2; exit 1; fi

echo "== a hand edit adds an account; reload applies it"
printf '\n[provider.beta]\nadapter = "claude"\nbilling = "free"\n' >> "$root/c/providers.toml"
out=$(m provider reload) || { echo "FAILED: reload exited non-zero" >&2; exit 1; }
[ "$out" = "reloaded 2 accounts" ] || { echo "FAILED: said '$out'" >&2; exit 1; }
m provider list | grep -q beta || { echo "FAILED: beta missing after reload" >&2; exit 1; }

echo "== a broken file: reload fails and the list is unchanged"
printf '[provider.alpha]\nadapter = \n' > "$root/c/providers.toml"
if m provider reload 2>"$root/err" >/dev/null; then echo "FAILED: reload of a bad file succeeded" >&2; exit 1; fi
[ -s "$root/err" ] || { echo "FAILED: no message" >&2; exit 1; }
m provider list | grep -q beta || { echo "FAILED: list changed after a bad reload" >&2; exit 1; }
echo "ok"
