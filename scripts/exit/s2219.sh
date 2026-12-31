#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# Task 2178 exit test: `mason provider test` with no --bin runs the project's `claude_bin`, and a
# credits account's env file key reaches the CLI with no OAuth token. Stand-in CLI only.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2219.XXXXXX)
e2e_env "$root"
trap 'rm -rf "$root"' EXIT
cargo build -q --workspace --bins
bin="$PWD/target/debug"
mkdir -p "$root/c/projects" "$root/d"
# A recording wrapper around the fake claude: it is the project's claude_bin.
cat > "$root/claude" <<SH
#!/bin/sh
{ echo "ran"; env | grep -E '^(ANTHROPIC_API_KEY|CLAUDE_CODE_OAUTH_TOKEN)=' || true; } > "\$FAKE_ENV_OUT.\$\$"
exec "$bin/fake-claude" "\$@"
SH
chmod +x "$root/claude"
codesign -s - "$root/claude" >/dev/null 2>&1 || true
printf 'ANTHROPIC_API_KEY=sk-from-env-file\n' > "$root/key.env"
cat > "$root/c/providers.toml" <<TOML
# SPDX-License-Identifier: GPL-3.0-or-later
[provider.sub]
adapter = "claude"
billing = "subscription"
[provider.cred]
adapter = "claude"
billing = "credits"
monthly_credit_usd = 100
cycle_day = 1
env_file = "$root/key.env"
TOML
cat > "$root/c/projects/p.toml" <<TOML
# SPDX-License-Identifier: GPL-3.0-or-later
path = "/tmp"
base = "main"
test = "true"
claude_bin = "$root/claude"
account = "sub"
TOML
plan='{"call":{"tool":"submit_plan","args":{"summary":"Add the thing","files":["src/lib.rs"],"approach":"Write it","acceptance_criteria":["it works"]}}}'
# One session per configured effort: a "steps" script plays its first turn in each scratch directory.
printf '{"steps":{"explore":[[%s]]}}\n' "$plan" > "$root/ok.json"
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
run() {  # ACCOUNT TAG
  rm -f "$root"/env.*
  FAKE_ENV_OUT="$root/env" CLAUDE_CODE_OAUTH_TOKEN=oauth-from-parent m provider test "$1" \
    --env "ANTHROPIC_BASE_URL=http://127.0.0.1:9" --env "FAKE_CLAUDE_SCRIPT=$root/ok.json" \
    --env "FAKE_ENV_OUT=$root/env" >"$root/$2.out" 2>&1 || { cat "$root/$2.out" >&2; echo "FAILED: $1" >&2; exit 1; }
  grep -q "claude_bin of project p" "$root/$2.out" || { cat "$root/$2.out" >&2; echo "FAILED: source line" >&2; exit 1; }
}
run sub sub
run cred cred
f=$(ls "$root"/env.* | head -1)
grep -q '^ran' "$f"
grep -q '^ANTHROPIC_API_KEY=sk-from-env-file' "$f" || { cat "$f" >&2; echo "FAILED: no key" >&2; exit 1; }
if grep -q '^CLAUDE_CODE_OAUTH_TOKEN=' "$f"; then cat "$f" >&2; echo "FAILED: OAuth token seen" >&2; exit 1; fi
echo "OK s2219"
