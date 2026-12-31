#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s1659 exit test: a `copilot` (GitHub Copilot CLI) account on the stand-in CLI passes `mason
# provider test` (explore, MASON MCP, plan accepted) and the session had no GitHub MCP server: the
# stand-in logs the servers it would have loaded and that is `mason` alone, even with the
# workspace-MCP switch in the caller's environment. A credit refusal is held with its reset and a
# signed-out CLI is reported. Stand-in only: no real copilot run was possible (docs/stages/s1659.md).
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s1659.XXXXXX)
e2e_env "$root"
trap 'rm -rf "$root"' EXIT
cargo test -q -p mason-adapters --lib copilot::
cargo test -q -p mason-adapters --test copilot a_session_loads_the_mason_server_and_never_githubs
cargo build -q --workspace --bins
bin=target/debug
mkdir -p "$root/c" "$root/d"
cat > "$root/c/providers.toml" <<'TOML'
# SPDX-License-Identifier: GPL-3.0-or-later
[provider.cp]
adapter = "copilot"
billing = "free"
co_author = "GPT-5-mini <noreply@openai.com>"
TOML
fx="$PWD/crates/adapters/fixtures/copilot"
plan='{"call":{"tool":"submit_plan","args":{"summary":"Add the thing","files":["src/lib.rs"],"approach":"Write it","acceptance_criteria":["it works"]}}}'
printf '{"turns":[[%s]]}\n' "$plan" > "$root/ok.json"
printf '{"turns":[[{"replay":"%s/credits_exhausted.jsonl"}]]}\n' "$fx" > "$root/lim.json"
printf '{"turns":[[{"replay":"%s/not_logged_in.jsonl"}]]}\n' "$fx" > "$root/out.json"
run() {  # SCRIPT OUT
  rc=0
  "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" provider test cp --bin "$PWD/$bin/fake-copilot" \
    --env "COPILOT_PROVIDER_BASE_URL=http://127.0.0.1:9" --env "FAKE_COPILOT_SCRIPT=$root/$1.json" >"$root/$2" 2>&1 || rc=$?
}
run ok o1
[ "$rc" = 0 ] && grep -q 'result: PASS' "$root/o1" || { cat "$root/o1" >&2; echo "FAILED: success" >&2; exit 1; }
[ -s "$root/ok.json.mcp" ] || { echo "FAILED: the stand-in logged no MCP servers" >&2; exit 1; }
if grep -v '^mason$' "$root/ok.json.mcp" | grep -q .; then
  cat "$root/ok.json.mcp" >&2; echo "FAILED: a session had an MCP server besides mason" >&2; exit 1
fi
if grep -q 'github' "$root/ok.json.mcp"; then echo "FAILED: GitHub MCP server loaded" >&2; exit 1; fi
run lim o2
[ "$rc" = 1 ] && grep -q 'January 1, 2027' "$root/o2" || { cat "$root/o2" >&2; echo "FAILED: credit hold" >&2; exit 1; }
run out o3
[ "$rc" = 1 ] && grep -qi 'log' "$root/o3" || { cat "$root/o3" >&2; echo "FAILED: signed out" >&2; exit 1; }
echo "s1659 OK"
