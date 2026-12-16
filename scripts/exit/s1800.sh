#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1800 exit test: a node whose signing keychain is locked. A real coordinator and a paired node
# (a second real masond whose signing state is a file the test rewrites). With the keychain locked:
#  1. `mason node status` on the node shows it and the unlock command on a line of its own;
#  2. the coordinator's alerts have a `keychain-locked` alert whose `command` is that line;
#  3. a suite whose command signs (xcodebuild without CODE_SIGNING_ALLOWED=NO) is not placed on the
#     node, and one that does not sign is.
# With it unlocked: the alert clears and the signing suite may go to the node again.
set -euo pipefail
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s1800.XXXXXX); daemon=""; node=""
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  [ -n "$node" ] && kill -9 "$node" 2>/dev/null || true
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=$PWD/target/debug
. scripts/lib/test-config.sh
owner=${USER:-owner}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
mn() { "$bin/mason" --data-dir "$root/nd" --config-dir "$root/nc" "$@"; }
jf() {  # FILTER: a python expression over the parsed document `j` on stdin
  python3 -I -c 'import json,sys; j=json.load(sys.stdin); print(eval(sys.argv[1]))' "$1"
}
fail() {
  echo "FAILED: $*" >&2; set +e
  m alerts --json >&2 2>&1; m config show --project scratch 2>&1 | grep -A3 'where suites run' >&2
  m node list >&2 2>&1; tail -15 "$root/masond.log" >&2; tail -15 "$root/node.log" >&2
  echo "FAILED: $*" >&2; exit 1
}
wait_for() {  # DESCRIPTION, python expression over the alerts JSON `j`
  local end=$((SECONDS + 120))
  until m alerts --json 2>/dev/null | jf "$2" | grep -q True; do
    [ $SECONDS -lt $end ] || fail "never: $1"
    sleep 0.2
  done
}
where() {  # SUITE: how the coordinator would place a run of it ("on node studio" when it has one)
  m config show --project scratch --json | jf "[p['text'] for p in j['places'] if p['suite'] == '$1'][0]"
}
export MASON_NO_MDNS=1
unset MASON_NODE

kc=/Users/masonnode/Library/Keychains/mason-signing.keychain-db
cmd="sudo -u masonnode -H security unlock-keychain $kc"
signing() {  # LOCKED (true|false)
  cat > "$root/signing.json" <<JSON
{"user": "masonnode", "host": "marmot", "boot": "09:12", "identities": 1,
 "keychains": [{"path": "$kc", "locked": $1}]}
JSON
}

echo "== setup: a repository, a coordinator and a node"
mkdir -p "$root/c/projects" "$root/nc" "$root/nd"
git init -q -b main "$root/repo"
mkdir -p "$root/repo/.mason"
cat > "$root/repo/.mason/mason.toml" <<'TOML'
schema = 1
start = "develop"

[resource.compile]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["swift-sign", "swift-plain"]
on_red = "develop"
max_rounds = 1
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.swift-sign]
command = "xcodebuild test -scheme Star"
parser = "tap"
min_tests = 1
level = "unit"

[suite.swift-plain]
command = "xcodebuild test -scheme Star CODE_SIGNING_ALLOWED=NO"
parser = "tap"
min_tests = 1
level = "unit"
TOML
echo scratch > "$root/repo/README"
git -C "$root/repo" add -A
git -C "$root/repo" -c user.name=t -c user.email=t@t commit -qm "base"
cat > "$root/c/projects/scratch.toml" <<TOML
path = "$root/repo"
base = "main"
test = "false"
claude_bin = "$bin/fake-claude"

[placement]
mode = "remote"
TOML
printf '[node]\nserve = true\nport = 0\nbind = ["127.0.0.1"]\n' > "$root/nc/daemon.toml"
printf '[nodes]\nenabled = true\n[nodes.default]\nmax_jobs = 4\nmin_disk_free_gb = 0\nmin_other_disk_free_gb = 0\n' > "$root/c/daemon.toml"
echo 0 > "$root/cpu"
signing true
MASON_NODE_ALLOW_UNSIGNED=1 MASON_TEST_CONFIG="$(test_config cpu_file="$root/cpu")" MASON_NODE_SIGNING_FILE="$root/signing.json" \
  MASON_NODE_TOOLCHAINS='{"rust":["1.96.0"],"xcode":["27.0"],"xctest":["testmanagerd"],"java":[]}' \
  "$bin/masond" --port 0 --data-dir "$root/nd" --config-dir "$root/nc" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/node.log" &
node=$!
MASON_NODE_POLL_MS=50 MASON_TEST_CONFIG="$(test_config cpu_file="$root/cpu")" \
  "$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
until m status >/dev/null 2>&1; do kill -0 "$daemon" || { cat "$root/masond.log" >&2; exit 1; }; sleep 0.1; done
until mn node status >/dev/null 2>&1; do kill -0 "$node" || { cat "$root/node.log" >&2; exit 1; }; sleep 0.1; done
code=$(mn node pair-code --json)
m node add --host "127.0.0.1:$(echo "$code" | jf "j['port']")" --fp "$(echo "$code" | jf "j['fingerprint']")" \
  --code "$(echo "$code" | jf "j['code']")" --name studio >/dev/null || fail "pairing"
mn node accept on >/dev/null || fail "accept on"
m node use on >/dev/null || fail "node use on"
m remote on >/dev/null
end=$((SECONDS + 120))
until m node list --json 2>/dev/null | jf "any(n.get('usable') for n in j['nodes'])" | grep -q True; do
  [ $SECONDS -lt $end ] || fail "the coordinator never saw the node usable"
  sleep 0.2
done

echo "== 1. locked: the node says so, with the command on a line of its own"
out=$(mn node status)
echo "$out" | grep -q "signing keychain $kc: LOCKED" || fail "node status does not show the locked keychain"
echo "$out" | grep -qxF "$cmd" || fail "node status does not print the unlock command on a line of its own"

echo "== 2. the coordinator's alert carries the command"
wait_for "a keychain-locked alert with the command" \
  "any(a['kind'] == 'keychain-locked' and a['command'] == '$cmd' and a['key'].endswith(':keychain-locked') for a in j['alerts'])"
m alerts | grep -qxF "$cmd" || fail "mason alerts does not print the command on a line of its own"
m alerts --json | jf "[a['text'] for a in j['alerts'] if a['kind'] == 'keychain-locked'][0]" \
  | grep -qx "node studio's signing keychain is locked: runs that sign are kept off it until it is unlocked" \
  || fail "the alert text differs"

echo "== 3. a signing run is not placed on the node; one that does not sign is"
case "$(where swift-sign)" in "on node studio"*) false;; esac || fail "a signing suite was placed on the node with its keychain locked"
case "$(where swift-plain)" in "on node studio"*) ;; *) false;; esac || fail "an unsigned build was kept off the node"

echo "== 4. unlocked: the alert clears and the signing run may go to the node"
signing false
wait_for "the alert to clear" "not any(a['kind'] == 'keychain-locked' for a in j['alerts'])"
end=$((SECONDS + 120))
until case "$(where swift-sign)" in "on node studio"*) true;; *) false;; esac; do
  [ $SECONDS -lt $end ] || fail "the signing suite never went to the node again"
  sleep 0.2
done
mn node status | grep -q "signing keychain $kc: unlocked" || fail "node status does not show it unlocked"
echo "s1800 passed"
