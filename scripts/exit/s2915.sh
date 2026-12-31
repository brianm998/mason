#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s2915 exit test: the owner changes a node's CPU and swap ceilings. A real coordinator and one
# paired node on loopback. `mason node set NODE max_other_cpu_pct 60` and `max_swap_used_gb 8`
# change daemon.toml (with a backup) and `mason node list` reports them; out-of-range values
# are refused and leave the file unchanged.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
command -v python3 >/dev/null || { echo "s2915 needs python3" >&2; exit 1; }
root=$(mktemp -d /tmp/mason-s2915.XXXXXX); daemon=""; node=""
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  [ -n "$node" ] && kill -9 "$node" 2>/dev/null || true
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --workspace --bins
bin=$PWD/target/debug
owner=${USER:-$(id -un)}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
mn() { "$bin/mason" --data-dir "$root/nd" --config-dir "$root/nc" "$@"; }
fail() { set +e; echo "FAILED: $*" >&2; tail -30 "$root/masond.log" >&2; tail -30 "$root/node.log" >&2; exit 1; }
export MASON_NO_MDNS=1

echo "== setup: a coordinator and a node"
mkdir -p "$root/c" "$root/nc" "$root/nd"
printf '[nodes]\nenabled = true\n' > "$root/c/daemon.toml"
printf '[node]\nserve = true\nport = 0\nbind = ["127.0.0.1"]\n' > "$root/nc/daemon.toml"
MASON_NODE_ALLOW_UNSIGNED=1 \
  "$bin/masond" --port 0 --data-dir "$root/nd" --config-dir "$root/nc" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/node.log" &
node=$!
"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || fail "masond exited"
daemon_wait "$node" "$root/node.log" mn node status || fail "the node exited"

echo "== pair the node"
code=$(mn node pair-code --json)
cf() { echo "$code" | python3 -I -c 'import json,sys; print(json.load(sys.stdin)[sys.argv[1]])' "$1"; }
m node add --host "127.0.0.1:$(cf port)" --fp "$(cf fingerprint)" --code "$(cf code)" --name studio >/dev/null || fail "pairing"

echo "== the two ceilings are set and reported"
m node set studio max_other_cpu_pct 60 >"$root/out1" || fail "cpu: $(cat "$root/out1")"
grep -q 'max_other_cpu_pct = 60 (was 50)' "$root/out1" || fail "cpu answer: $(cat "$root/out1")"
m node set studio max_swap_used_gb 8 >"$root/out2" || fail "swap: $(cat "$root/out2")"
grep -q 'max_swap_used_gb = 8 (was 4)' "$root/out2" || fail "swap answer: $(cat "$root/out2")"
grep -q 'max_other_cpu_pct = 60' "$root/c/daemon.toml" || fail "file lacks the cpu ceiling"
grep -q 'max_swap_used_gb = 8' "$root/c/daemon.toml" || fail "file lacks the swap ceiling"
ls "$root"/c/daemon.toml.*.bak >/dev/null || fail "no backup"
m node list | grep -q 'max_other_cpu_pct 60, max_swap_used_gb 8' || fail "list: $(m node list)"

echo "== out-of-range values are refused and the file stays"
before=$(cat "$root/c/daemon.toml")
for bad in "max_other_cpu_pct 0" "max_other_cpu_pct 101" "max_swap_used_gb 100001" "max_other_cpu_pct many"; do
  # shellcheck disable=SC2086
  if m node set studio $bad >"$root/bad" 2>&1; then fail "accepted: $bad"; fi
done
[ "$before" = "$(cat "$root/c/daemon.toml")" ] || fail "the file changed on a refusal"
echo "ok"
