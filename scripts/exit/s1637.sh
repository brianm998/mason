#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s1637 exit test: a codex account with the stand-in CLI replaying the (synthetic) usage-limit
# fixture is held as a usage limit with the reset time. No real Codex run: none was possible.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s1637.XXXXXX)
e2e_env "$root"
trap 'rm -rf "$root"' EXIT
cargo test -q -p mason-adapters --lib codex::
cargo build -q --workspace --bins
bin=target/debug
mkdir -p "$root/c" "$root/d"
cat > "$root/c/providers.toml" <<'TOML'
# SPDX-License-Identifier: GPL-3.0-or-later
[provider.fx]
adapter = "codex"
billing = "subscription"
TOML
printf '{"turns":[[{"replay":"%s"}]]}\n' "$PWD/crates/adapters/fixtures/codex/usage_limit.jsonl" > "$root/lim.json"
rc=0
"$bin/mason" --data-dir "$root/d" --config-dir "$root/c" provider test fx --bin "$PWD/$bin/fake-codex" \
  --env "OPENAI_BASE_URL=http://127.0.0.1:9" --env "FAKE_CODEX_SCRIPT=$root/lim.json" >"$root/o" 2>&1 || rc=$?
[ "$rc" = 1 ] && grep -q 'usage limit is reached' "$root/o" || { cat "$root/o" >&2; echo "FAILED: limit" >&2; exit 1; }
grep -q '3:00 pm' "$root/o" || { cat "$root/o" >&2; echo "FAILED: reset time" >&2; exit 1; }
echo "s1637 OK"
