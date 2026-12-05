#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1645 exit test: MASON's own .mason/mason.toml has [edit_check.rust]; `mason hook edit-check`
# with that command reports exactly one error for an edit that adds a missing brace, and nothing
# for a formatting difference alone or for an error that was already there.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo build -q -p mason-pipeline --bin mason
mason="${CARGO_TARGET_DIR:-$PWD/target}/debug/mason"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/wt/src" "$tmp/session"
policy="$tmp/session/edit_check.json"

# Load the command from the definition itself.
python3 -I - "$PWD/.mason/mason.toml" "$tmp/wt" "$policy" <<'PY'
import json, sys, tomllib
d = tomllib.load(open(sys.argv[1], "rb"))
c = d["edit_check"]["rust"]
json.dump({"worktree": sys.argv[2], "checks": [{"language": "rust", "globs": c["globs"], "command": c["command"]}]}, open(sys.argv[3], "w"))
PY

input=$(printf '{"tool_name":"Write","cwd":"%s","tool_input":{"file_path":"%s"}}' "$tmp/wt" "$tmp/wt/src/lib.rs")
write() {
    printf '%s' "$input" | "$mason" hook edit-snapshot --policy "$policy"
    printf '%b' "$1" >"$tmp/wt/src/lib.rs"
    printf '%s' "$input" | "$mason" hook edit-check --policy "$policy"
}
fail() { echo "FAIL: $1: $2" >&2; exit 1; }

out=$(write 'fn main() {}\n')
[ -z "$out" ] || fail "a clean file was reported" "$out"
out=$(write 'fn   main()   {}\n')
[ -z "$out" ] || fail "a formatting difference was reported" "$out"
out=$(write 'fn main() {\n    if true {\n}\n')
n=$(printf '%s' "$out" | grep -o 'unclosed delimiter' | wc -l | tr -d ' ')
[ "$n" = 1 ] || fail "expected exactly one error, got $n" "$out"
out=$(write 'fn main() {\n    if true {\n}\n// more\n')
[ -z "$out" ] || fail "an old error was reported" "$out"
echo ok
