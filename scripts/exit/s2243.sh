#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2243 exit test: `mason hook bash` rewrites a build and a test through a project's [hook.bash],
# refuses a UI-test run, and `mason doctor` flags a foreign Bash hook.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(dirname "$0")/../.."
cargo build -q -p mason-pipeline
bin="$(cargo metadata --format-version 1 --no-deps | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')/debug"
root=$(mktemp -d /tmp/mason-s2243.XXXXXX)
e2e_env "$root"
trap 'rm -rf "$root"' EXIT
proj="$root/proj"
mkdir -p "$proj/.mason/scripts" "$proj/.claude" "$root/c/projects" "$root/d"
git -C "$proj" init -q
cat >"$proj/.mason/mason.toml" <<'T'
[hook.bash]
rewrite = ".mason/scripts/rw.sh"
[[hook.bash.pattern]]
match = "just build"
class = "compile"
[[hook.bash.pattern]]
match = "just test"
class = "test-suite"
T
printf '#!/bin/sh\nread c\necho "signed $c"\n' >"$proj/.mason/scripts/rw.sh"
chmod +x "$proj/.mason/scripts/rw.sh"
cat >"$proj/.claude/settings.json" <<'J'
{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"python3 heavy_wrap.py"}]}]}}
J
printf 'path = "%s"\nbase = "main"\ntest = "true"\n' "$proj" >"$root/c/projects/fx.toml"
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
hook() {
  printf '{"tool_name":"Bash","cwd":"%s","tool_input":{"command":"%s"}}' "$proj" "$1" |
    CLAUDE_PROJECT_DIR="$proj" m hook bash
}
out=$(hook "just build x"); grep -q -- '--needs compile .*signed just build x' <<<"$out"
out=$(hook "just test"); grep -q -- '--needs test-suite .*signed just test' <<<"$out"
out=$(hook "xcodebuild test -scheme AppUITests"); grep -q '"permissionDecision":"deny"' <<<"$out"
out=$(hook "ls"); [ -z "$out" ]
out=$(m doctor 2>&1 || true); grep -q 'registers a Bash hook other than' <<<"$out" || { echo "$out"; exit 1; }
echo "s2243 OK"
