#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2252 exit test: a scratch project with agents = ["claude", "codex"] loads and `mason project
# show` lists both with their protections; a project naming an unknown adapter, a codex without
# the acknowledgement, or an adapter with no account is refused (task 2195).
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
cargo build -q -p mason-pipeline --bin mason
root=$(mktemp -d /tmp/mason-s2252.XXXXXX)
e2e_env "$root"
trap 'rm -rf "$root"' EXIT
mkdir -p "$root/c/projects" "$root/repo"
printf '[provider.cl]\nadapter = "claude"\nbilling = "free"\n[provider.cx]\nadapter = "codex"\nbilling = "free"\n' > "$root/c/providers.toml"
m() { target/debug/mason --data-dir "$root/d" --config-dir "$root/c" "$@"; }
write() { # extra lines
  printf 'path = "%s"\nbase = "main"\ntest = "true"\n%s\n' "$root/repo" "$1" > "$root/c/projects/scratch.toml"
}

write 'agents = ["claude", "codex"]
agents_ack = ["codex-without-guard-hook"]'
out=$(m project show scratch)
echo "$out"
echo "$out" | grep -q 'claude (preferred, default)' || { echo "FAILED: claude is not listed as preferred and default" >&2; exit 1; }
echo "$out" | grep -q 'codex: no command guard hook' || { echo "FAILED: codex's protections are not listed" >&2; exit 1; }

refused() { # extra lines, what, expected text
  write "$1"
  if err=$(m project show scratch 2>&1); then echo "FAILED: $2 was accepted" >&2; exit 1; fi
  echo "$err" | grep -q "$3" || { echo "FAILED: wrong refusal for $2: $err" >&2; exit 1; }
}
refused 'agents = ["claude", "nosuch"]' "an unknown adapter" "not registered"
refused 'agents = ["claude", "codex"]' "codex without the acknowledgement" "codex-without-guard-hook"
printf '[provider.cl]\nadapter = "claude"\nbilling = "free"\n' > "$root/c/providers.toml"
refused 'agents = ["claude", "codex"]
agents_ack = ["codex-without-guard-hook"]' "codex with no account" "no account"
echo "OK s2252"
