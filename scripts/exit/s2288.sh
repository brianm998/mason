#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2288 exit test (task 2250, decision 2063): the help chat of an owner-action task. A real masond
# on a scratch project; the owner files an owner-action task with two items and a proposed code
# task. `mason task help <id> --item X --print-prompt` prints the chat's first prompt, which names
# the task and item X and opens no session; the same call on the code task exits non-zero. Then
# the daemon's own tests of the chat run. No model, no network, no timing assertions.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2288.XXXXXX); daemon=""
cleanup() {
  if [ -n "$daemon" ]; then kill -9 "$daemon" 2>/dev/null || true; wait "$daemon" 2>/dev/null || true; fi
  [ -x target/debug/step-host-ctl ] && target/debug/step-host-ctl reap "$root/d/h" >/dev/null 2>&1 || true
  rm -rf "$root"
}
trap cleanup EXIT
fail() { echo "FAILED: $*" >&2; tail -20 "$root/masond.log" >&2 || true; exit 1; }
. scripts/lib/e2e.sh
e2e_build --features mason-daemon/test-config -p mason-daemon -p mason-pipeline -p mason-adapters --bins
bin=$PWD/target/debug
owner=${USER:-owner}
cdir=$root/c; mkdir -p "$cdir/projects"
m() { MASON_AS="$owner" "$bin/mason" --data-dir "$root/d" --config-dir "$cdir" "$@"; }

echo '{"steps": {}}' > "$root/script.json"
git init -q --bare -b main "$root/o.git"
git clone -q "$root/o.git" "$root/r" 2>/dev/null
git -C "$root/r" checkout -q -b main
echo base > "$root/r/README"
git -C "$root/r" add -A
git -C "$root/r" -c user.name=t -c user.email=t@t commit -qm base
git -C "$root/r" push -q origin main
git -C "$root/r" checkout -q -b owner-work
cat > "$cdir/projects/one.toml" <<TOML
path = "$root/r"
base = "main"
remote = "origin"
test = "true"
claude_bin = "$bin/fake-claude"
[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML

"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$cdir" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>"$root/masond.log" &
daemon=$!
until m status >/dev/null 2>&1; do kill -0 "$daemon" || fail "masond did not start"; sleep 0.1; done

cat > "$root/items.json" <<'JSON'
[{"name": "APPLE_P12", "scope": "env:release", "how": "Export the certificate", "encode": "base64"},
 {"name": "ASC_KEY_ID", "scope": "var", "how": "Copy the key id from App Store Connect"}]
JSON
oa=$(m --json task add "Release secrets for the train" --project one --body "These secrets let the release workflow sign; only the owner holds them." --owner-action "$root/items.json" | sed -n 's/.*"task": *\([0-9][0-9]*\).*/\1/p' | head -1)
[ -n "$oa" ] || fail "the owner-action task was not filed"
code=$(m --json task add "A code task" --project one --body x --proposed | sed -n 's/.*"task": *\([0-9][0-9]*\).*/\1/p' | head -1)
[ -n "$code" ] || fail "the code task was not filed"

echo "== the prompt of the help chat on #$oa, stuck on ASC_KEY_ID"
out=$(m task help "$oa" --item ASC_KEY_ID --print-prompt) || fail "task help failed on an owner-action task"
echo "$out" | grep -q "task #$oa" || fail "the prompt does not name task #$oa: $out"
echo "$out" | grep -q "Release secrets for the train" || fail "the prompt does not name the title"
echo "$out" | grep -q "stuck on item ASC_KEY_ID" || fail "the prompt does not name the item"
echo "$out" | grep -q -- "- APPLE_P12 (scope env:release)" || fail "the prompt does not list every item"
if echo "$out" | grep -qi '"value"'; then fail "the prompt carries a value key"; fi
m session list | grep -q "owner-action" && fail "--print-prompt opened a session"

echo "== the same on code task #$code is refused"
if m task help "$code" --item ASC_KEY_ID --print-prompt >"$root/code.out" 2>&1; then
  fail "task help on a code task succeeded: $(cat "$root/code.out")"
fi
grep -q "not an owner-action task" "$root/code.out" || fail "the refusal does not say why: $(cat "$root/code.out")"

echo "== an unknown item is refused"
if m task help "$oa" --item NOPE --print-prompt >/dev/null 2>&1; then fail "an unknown item was accepted"; fi

kill -9 "$daemon" 2>/dev/null || true; wait "$daemon" 2>/dev/null || true; daemon=""
[ -n "${MASON_TESTS_ALREADY_RAN:-}" ] || cargo test -q -p mason-daemon --lib -- owneraction_help::
[ -n "${MASON_TESTS_ALREADY_RAN:-}" ] || cargo test -q -p mason-daemon --test it -- owner_action_help::
echo "s2288 OK"
