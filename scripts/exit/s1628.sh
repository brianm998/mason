#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# Task 1633 exit test: `mason provider test` on a fake-claude and a fake-codex account. Stand-in
# CLIs only: no network, no real provider. Checks the report and the exit status for success,
# a logged-out CLI, a CLI that never reaches MCP, and --record's scrubbed output.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s1628.XXXXXX)
e2e_env "$root"
trap 'rm -rf "$root"' EXIT
cargo build -q --workspace --bins
bin=target/debug
mkdir -p "$root/c" "$root/d"
cat > "$root/c/providers.toml" <<'TOML'
# SPDX-License-Identifier: GPL-3.0-or-later
[provider.fc]
adapter = "claude"
billing = "subscription"
[provider.fx]
adapter = "codex"
billing = "subscription"
TOML
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
plan='{"call":{"tool":"submit_plan","args":{"summary":"Add the thing","files":["src/lib.rs"],"approach":"Write it","acceptance_criteria":["it works"]}}}'
# `provider test` runs one session per configured effort (task 2793). A "steps" script counts per
# scratch directory, so each effort's session plays the first turn.
script() { printf '{"steps":{"explore":[[%s]]}}\n' "$1" > "$root/$2.json"; }
script "$plan" ok
script "$plan" okx
script '{"say":"I have no tools"}' nomcp
script "{\"replay\":\"$PWD/crates/adapters/fixtures/claude/synthetic_not_logged_in.jsonl\"}" loggedout
base="ANTHROPIC_BASE_URL=http://127.0.0.1:9"
expect() {  # LABEL WANT-STATUS OUT-FILE PATTERN
  local label=$1 want=$2 out=$3 pat=$4
  [ "$rc" = "$want" ] || { cat "$out" >&2; echo "FAILED: $label: exit $rc, wanted $want" >&2; exit 1; }
  grep -q -- "$pat" "$out" || { cat "$out" >&2; echo "FAILED: $label: no \"$pat\"" >&2; exit 1; }
  echo "   $label: exit $rc, \"$pat\""
}

echo "== claude account"
rc=0; m provider test fc --bin "$PWD/$bin/fake-claude" --env "$base" --env "FAKE_CLAUDE_SCRIPT=$root/ok.json" >"$root/o1" 2>&1 || rc=$?
expect "success" 0 "$root/o1" "result: PASS"
efforts=$(grep -c '^--- effort ' "$root/o1") || true
passes=$(grep -c '^result: PASS' "$root/o1") || true
[ "$efforts" -ge 2 ] && [ "$passes" = "$efforts" ] || { cat "$root/o1" >&2; echo "FAILED: $passes passes for $efforts efforts" >&2; exit 1; }
rc=0; m provider test fc --bin "$PWD/$bin/fake-claude" --env "$base" --env "FAKE_CLAUDE_SCRIPT=$root/loggedout.json" >"$root/o2" 2>&1 || rc=$?
expect "not logged in" 1 "$root/o2" "log the claude CLI in"
rc=0; m provider test fc --bin "$PWD/$bin/fake-claude" --env "$base" --env "FAKE_CLAUDE_SCRIPT=$root/nomcp.json" >"$root/o3" 2>&1 || rc=$?
expect "MCP missing" 1 "$root/o3" "MCP bridge"
rc=0; m provider test fc --bin /nonexistent/claude --env "$base" >"$root/o4" 2>&1 || rc=$?
expect "no CLI" 1 "$root/o4" "install the claude CLI"

echo "== codex account"
rc=0; m provider test fx --bin "$PWD/$bin/fake-codex" --env "OPENAI_BASE_URL=http://127.0.0.1:9" --env "FAKE_CODEX_SCRIPT=$root/okx.json" >"$root/o5" 2>&1 || rc=$?
expect "success" 0 "$root/o5" "result: PASS"

echo "== --record"
fakekey="sk""-ant-api03-0123456789abcdefABCD"   # split so the source line is not shaped like a key
script '{"say":"in /Users/someone/x key '"$fakekey"'"},'"$plan" rec
rc=0; m provider test fc --bin "$PWD/$bin/fake-claude" --env "$base" --env "FAKE_CLAUDE_SCRIPT=$root/rec.json" --record "$root/fx" >"$root/o6" 2>&1 || rc=$?
expect "recorded" 0 "$root/o6" "recorded: $root/fx/claude/real_explore.jsonl"
if grep -q "/Users/someone\|$fakekey" "$root/fx/claude/real_explore.jsonl"; then
  echo "FAILED: the recording kept a path or a key" >&2; exit 1
fi
echo "   scrubbed: no home path, no key"

echo "== unknown account"
rc=0; m provider test nope >"$root/o7" 2>&1 || rc=$?
[ "$rc" = 1 ] && grep -q 'no account "nope"' "$root/o7" || { cat "$root/o7" >&2; echo "FAILED: unknown account" >&2; exit 1; }
echo "   exit 1 and the accounts are listed"
echo "s1628 ok"
