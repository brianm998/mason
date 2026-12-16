#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2596 exit test: a node unlocks its own signing keychain from a 0600 password file. A real
# coordinator and a paired node (a second real masond) whose `security` is a fake program
# (MASON_NODE_SECURITY_BIN) that unlocks only with the right `-p` password. The node runs as a
# LaunchDaemon would (MASON_NODE_SESSION=daemon).
#  1. keychain locked + a valid password file (mode 0600, the node user's): the node's status
#     reports it unlocked within one check and `mason alerts` has no keychain-locked alert;
#  2. the file removed and the keychain locked again: the alert and `mason node status` say to
#     create the password file (path, mode 0600), not the sudo command, and the password is
#     nowhere in them;
#  3. a file with mode 0644 is refused and the alert says why.
set -euo pipefail
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2596.XXXXXX); daemon=""; node=""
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
  m alerts --json >&2 2>&1;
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
export MASON_NO_MDNS=1
unset MASON_NODE

kc=$root/mason-signing.keychain-db
pw='s3cret-pw-2596'
pf=$root/signing-keychain.pass
mkdir -p "$root/c" "$root/nc" "$root/nd" "$root/fake"
cat > "$root/fake/security" <<'SH'
#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# A fake security(1): the keychain is locked while $FAKE_STATE/locked exists.
case "$1" in
  list-keychains) echo "    \"$FAKE_KC\"" ;;
  show-keychain-info)
    if [ -e "$FAKE_STATE/locked" ]; then echo "SecKeychainCopySettings: User interaction is not allowed." >&2; exit 36; fi
    echo "Keychain \"$2\" no-timeout" >&2 ;;
  unlock-keychain)
    [ "$2" = "-p" ] && [ "$3" = "$(cat "$FAKE_STATE/realpw")" ] || { echo "bad password" >&2; exit 51; }
    rm -f "$FAKE_STATE/locked" ;;
  set-keychain-settings) : > "$FAKE_STATE/settings" ;;
  find-identity) echo "     1 valid identities found" ;;
esac
SH
chmod +x "$root/fake/security"
echo "$pw" > "$root/fake/realpw"
export FAKE_STATE=$root/fake FAKE_KC=$kc
lock() { : > "$root/fake/locked"; }
echo "x" > "$kc"

printf '[node]\nserve = true\nport = 0\nbind = ["127.0.0.1"]\n' > "$root/nc/daemon.toml"
printf '[nodes]\nenabled = true\n[nodes.default]\nmax_jobs = 4\nmin_disk_free_gb = 0\nmin_other_disk_free_gb = 0\n' > "$root/c/daemon.toml"
echo 0 > "$root/cpu"
lock
printf '%s\n' "$pw" > "$pf"; chmod 600 "$pf"
MASON_NODE_ALLOW_UNSIGNED=1 MASON_TEST_CONFIG="$(test_config cpu_file="$root/cpu")" MASON_NODE_SECURITY_BIN="$root/fake/security" \
  MASON_NODE_SESSION=daemon MASON_NODE_SIGNING_PASS_FILE="$pf" \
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
end=$((SECONDS + 120))
until m node list --json 2>/dev/null | jf "any(n.get('usable') for n in j['nodes'])" | grep -q True; do
  [ $SECONDS -lt $end ] || fail "the coordinator never saw the node usable"
  sleep 0.2
done

echo "== 1. locked + a valid password file: the node unlocks it itself"
end=$((SECONDS + 60))
until mn node status | grep -q "signing keychain $kc: unlocked"; do
  [ $SECONDS -lt $end ] || fail "node status never showed the keychain unlocked"
  sleep 0.2
done
[ -e "$root/fake/settings" ] || fail "set-keychain-settings was not run"
wait_for "no keychain-locked alert" "not any(a['kind'] == 'keychain-locked' for a in j['alerts'])"

echo "== 2. no password file, locked again: the advice is the file, not sudo"
rm -f "$pf"; lock
end=$((SECONDS + 60))
until mn node status | grep -q "signing keychain $kc: LOCKED"; do
  [ $SECONDS -lt $end ] || fail "node status never showed it locked"
  sleep 0.2
done
wait_for "a keychain-locked alert" "any(a['kind'] == 'keychain-locked' for a in j['alerts'])"
adv=$(m alerts --json | jf "[a['command'] for a in j['alerts'] if a['kind'] == 'keychain-locked'][0]")
echo "$adv" | grep -qF "$pf" || fail "the advice does not name the password file: $adv"
echo "$adv" | grep -qF "0600" || fail "the advice does not name the mode: $adv"
case "$adv" in *sudo*) fail "the advice offers sudo: $adv";; esac
m alerts --json | jf "[a['text'] for a in j['alerts'] if a['kind'] == 'keychain-locked'][0]" \
  | grep -q "^node studio's signing keychain is locked since " || fail "the alert text differs"
for out in "$(m alerts --json)" "$(mn node status)" "$(mn node status --json 2>/dev/null || true)"; do
  case "$out" in *"$pw"*) fail "the password appears in an output";; esac
done

echo "== 3. a file with wider permissions is refused"
printf '%s\n' "$pw" > "$pf"; chmod 644 "$pf"
end=$((SECONDS + 60))
until m alerts --json | jf "any('0644' in a['command'] for a in j['alerts'] if a['kind'] == 'keychain-locked')" | grep -q True; do
  [ $SECONDS -lt $end ] || fail "the refusal was never reported"
  sleep 0.2
done
mn node status | grep -q "signing keychain $kc: LOCKED" || fail "a refused file unlocked it"
chmod 600 "$pf"
wait_for "the node unlocking once the file is right" "not any(a['kind'] == 'keychain-locked' for a in j['alerts'])"
grep -rq "$pw" "$root/node.log" "$root/masond.log" && fail "the password is in a log"
echo "s2596 passed"
