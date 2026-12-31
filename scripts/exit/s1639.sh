#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s1639 exit test: an `agy` (Antigravity) account on the stand-in CLI passes `mason provider test`
# (explore, MASON MCP, plan accepted), a weekly-quota refusal is held with its reset, a signed-out
# CLI is reported, and a usage probe through the stand-in fills the account's weekly window.
# Stand-in only: no real agy run was possible (docs/stages/s1639.md).
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s1639.XXXXXX)
e2e_env "$root"
trap 'rm -rf "$root"' EXIT
cargo test -q -p mason-adapters --lib antigravity::
cargo test -q -p mason-adapters --test antigravity the_usage_probe_reads_the_weekly_window
cargo build -q --workspace --bins
bin=target/debug
mkdir -p "$root/c" "$root/d"
cat > "$root/c/providers.toml" <<'TOML'
# SPDX-License-Identifier: GPL-3.0-or-later
[provider.ag]
adapter = "agy"
billing = "free"
co_author = "Gemini <noreply@google.com>"
TOML
fx="$PWD/crates/adapters/fixtures/antigravity"
plan='{"call":{"tool":"submit_plan","args":{"summary":"Add the thing","files":["src/lib.rs"],"approach":"Write it","acceptance_criteria":["it works"]}}}'
printf '{"turns":[[%s]]}\n' "$plan" > "$root/ok.json"
printf '{"turns":[[{"replay":"%s/quota_exhausted.jsonl"}]]}\n' "$fx" > "$root/lim.json"
printf '{"turns":[[{"replay":"%s/not_logged_in.jsonl"}]]}\n' "$fx" > "$root/out.json"
run() {  # SCRIPT OUT
  rc=0
  "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" provider test ag --bin "$PWD/$bin/fake-agy" \
    --env "GOOGLE_GEMINI_BASE_URL=http://127.0.0.1:9" --env "FAKE_AGY_SCRIPT=$root/$1.json" >"$root/$2" 2>&1 || rc=$?
}
run ok o1
[ "$rc" = 0 ] && grep -q 'result: PASS' "$root/o1" || { cat "$root/o1" >&2; echo "FAILED: success" >&2; exit 1; }
run lim o2
[ "$rc" = 1 ] && grep -q '3h12m5s' "$root/o2" || { cat "$root/o2" >&2; echo "FAILED: quota hold" >&2; exit 1; }
run out o3
[ "$rc" = 1 ] && grep -qi 'log' "$root/o3" || { cat "$root/o3" >&2; echo "FAILED: signed out" >&2; exit 1; }
echo "s1639 OK"
