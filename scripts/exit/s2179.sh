#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2179 exit test: the machine assessment of the New Project session (task 2114). Two real
# daemons on loopback, a coordinator and one paired node. A session is opened, the owner asks
# POST /newproject/{id}/assess, and the stored inventory names both machines (the coordinator
# and the node) with git found on each. A stranger is refused.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
command -v python3 >/dev/null || { echo "s2179 needs python3" >&2; exit 1; }
root=$(mktemp -d /tmp/mason-s2179.XXXXXX); daemon=""; node=""
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  [ -n "$node" ] && kill -9 "$node" 2>/dev/null || true
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=$PWD/target/debug
owner=${USER:-$(id -un)}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
mn() { "$bin/mason" --data-dir "$root/nd" --config-dir "$root/nc" "$@"; }
fail() { set +e; echo "FAILED: $*" >&2; tail -30 "$root/masond.log" >&2; tail -30 "$root/node.log" >&2; exit 1; }
js() { python3 -I -c "import json,sys; d=json.load(open(sys.argv[1])); print(eval(sys.argv[2]))" "$root/out" "$1"; }
export MASON_NO_MDNS=1

echo "== setup: a project to borrow agent settings from, a root, a coordinator and a node"
mkdir -p "$root/c/projects" "$root/nc" "$root/nd" "$root/repo" "$root/new"
git init -q --bare -b main "$root/origin.git"
git clone -q "$root/origin.git" "$root/repo" 2>/dev/null
git -C "$root/repo" checkout -q -b main
echo base > "$root/repo/base.txt"
git -C "$root/repo" add -A
git -C "$root/repo" -c user.name=t -c user.email=t@t commit -qm init
git -C "$root/repo" push -q origin main
printf '[onboarding]\nroots = ["%s"]\n' "$root/new" > "$root/c/daemon.toml"
cat > "$root/script.json" <<'JSON'
{"steps": {"newproject": [[{"say": "What do you want to build?"}]]}}
JSON
cat > "$root/c/projects/scratch.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "true"
claude_bin = "$bin/fake-claude"
step_timeout_s = 120
[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML
printf '[node]\nserve = true\nport = 0\nbind = ["127.0.0.1"]\n' > "$root/nc/daemon.toml"
MASON_NODE_ALLOW_UNSIGNED=1 \
  "$bin/masond" --port 0 --data-dir "$root/nd" --config-dir "$root/nc" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/node.log" &
node=$!
"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || fail "masond exited"
daemon_wait "$node" "$root/node.log" mn node status || fail "the node exited"
daemon_wait "$daemon" "$root/masond.log" test -s "$root/d/daemon.json" || fail "no daemon.json"
port=$(python3 -I -c "import json,sys; print(json.load(open(sys.argv[1]))['port'])" "$root/d/daemon.json")
api() {  # WHO METHOD PATH [BODY]: prints the status code, body in $root/out
  curl -H "x-mason-secret: $(cat "$root/d/owner.secret")" -s -o "$root/out" -w '%{http_code}' -X "$2" -H "x-mason-as: $1" -H 'content-type: application/json' \
    ${4:+--data "$4"} "http://127.0.0.1:$port$3"
}

agent_api() {  # METHOD PATH [BODY]: as api, with a run token no live run holds in place of the secret
  curl -H "x-mason-run-token: r999999.00" -s -o "$root/out" -w '%{http_code}' -X "$1" -H "x-mason-as: $owner" -H 'content-type: application/json' \
    ${3:+--data "$3"} "http://127.0.0.1:$port$2"
}

echo "== pair the node"
code=$(mn node pair-code --json)
cf() { echo "$code" | python3 -I -c 'import json,sys; print(json.load(sys.stdin)[sys.argv[1]])' "$1"; }
m node add --host "127.0.0.1:$(cf port)" --fp "$(cf fingerprint)" --code "$(cf code)" --name studio >/dev/null || fail "pairing"

echo "== a session; the owner asks for the assessment"
[ "$(api "$owner" POST /newproject '{}')" = 200 ] || fail "open: $(cat "$root/out")"
id=$(js "d['session']['id']")
end=$((SECONDS + 90))
until api "$owner" GET "/sessions/$id" >/dev/null && [ "$(js "d['session']['turns']")" -ge 1 ] && [ "$(js "d['session']['state']")" = open ]; do
  [ $SECONDS -lt $end ] || fail "the first turn did not finish"; sleep 0.3
done
[ "$(agent_api POST "/newproject/$id/assess" '{}')" = 401 ] || fail "a non-owner credential asked for the assessment"
[ "$(api "$owner" POST "/newproject/$id/assess" '{}')" = 200 ] || fail "assess: $(cat "$root/out")"

echo "== the stored inventory names both machines and git was found on each"
[ "$(api "$owner" GET "/newproject/$id")" = 200 ] || fail "show"
for machine in coordinator studio; do
  found=$(js "[t['found'] for t in d['inventory']['$machine']['inventory']['tools'] if t['name']=='git'][0]") \
    || fail "no inventory for $machine: $(head -c 600 "$root/out")"
  [ "$found" = yes ] || fail "git was not found on $machine ($found)"
done
echo "ok"
