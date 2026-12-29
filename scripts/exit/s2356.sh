#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2356 exit test (task 2327, decision 2131): owner-action items carry typed blocks. A real masond
# on a scratch project; the owner files an owner-action task with one `command` block and one
# `edit` block through `mason task add --owner-action`; `mason task show` prints the edit's file
# path and the command, and the body has no per-item "Done:" tick lines. An item with a `value`
# key, and a block with one, are refused. No model, no network, no timing assertions.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2356.XXXXXX); daemon=""
e2e_env "$root"
cleanup() {
  if [ -n "$daemon" ]; then kill -9 "$daemon" 2>/dev/null || true; wait "$daemon" 2>/dev/null || true; fi
  [ -x target/debug/step-host-ctl ] && target/debug/step-host-ctl reap "$root/d/h" >/dev/null 2>&1 || true
  rm -rf "$root"
}
trap cleanup EXIT
fail() { echo "FAILED: $*" >&2; tail -20 "$root/masond.log" >&2 || true; exit 1; }
cargo build -q --features mason-daemon/test-config -p mason-daemon -p mason-pipeline -p mason-adapters --bins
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
daemon_wait "$daemon" "$root/masond.log" m status || fail "masond did not start"

cat > "$root/items.json" <<'JSON'
[{"name": "Reload the daemon config", "scope": "manual",
  "blocks": [
    {"kind": "text", "text": "Add the table, then reload."},
    {"kind": "edit", "file": "~/.config/mason/daemon.toml", "action": "add", "content": "[notify]\nsay = true"},
    {"kind": "command", "run": "mason project reload --project one", "host": "this Mac"}]}]
JSON
oa=$(m --json task add "Edit the config" --project one --body "Turns the alerts on; only the owner can edit the file." --owner-action "$root/items.json" | sed -n 's/.*"task": *\([0-9][0-9]*\).*/\1/p' | head -1)
[ -n "$oa" ] || fail "the owner-action task was not filed"

echo "== task show prints the edit's file and the command"
out=$(m task show "$oa") || fail "task show failed"
echo "$out" | grep -q "edit ~/.config/mason/daemon.toml (add)" || fail "no edit path: $out"
echo "$out" | grep -q "mason project reload --project one" || fail "no command: $out"
echo "$out" | grep -q "say = true" || fail "no edit content: $out"

echo "== the body has no per-item Done lines"
js=$(m --json task show "$oa") || fail "task show --json failed"
if echo "$js" | grep -q -- '- Done:'; then fail "the body still has Done lines: $js"; fi
echo "$js" | grep -q 'Edit `~/.config/mason/daemon.toml` (add):' || fail "the body does not render the edit: $js"

echo "== a value key is refused"
cat > "$root/bad-value.json" <<'JSON'
[{"name": "K", "scope": "manual", "how": "h", "blocks": [{"kind": "text", "text": "t", "value": "s3cret"}]}]
JSON
if m task add "Bad" --project one --body x --owner-action "$root/bad-value.json" >"$root/bad.out" 2>&1; then
  fail "a block with a value key was accepted"
fi
grep -q "item 1, block 1" "$root/bad.out" || fail "the refusal does not name the item and block: $(cat "$root/bad.out")"
cat > "$root/bad-item.json" <<'JSON'
[{"name": "K", "scope": "manual", "how": "h", "value": "s3cret"}]
JSON
if m task add "Bad" --project one --body x --owner-action "$root/bad-item.json" >/dev/null 2>&1; then
  fail "an item with a value key was accepted"
fi

kill -9 "$daemon" 2>/dev/null || true; wait "$daemon" 2>/dev/null || true; daemon=""
echo "s2356 OK"
