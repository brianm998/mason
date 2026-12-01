#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1427 exit test: the per-file check after each edit (decision 1417).
#  1. A scripted agent writes a Rust file with a missing brace: the PostToolUse hook, with
#     the real rustfmt, hands the parse error back. No run_check is involved.
#  2. An edit to a file that already had that error reports nothing, and neither does a
#     check whose tool is missing.
#  3. The unit tests: only new errors, the time box, the setting's validation and the
#     session's settings.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo build -q -p mason-pipeline --bin mason
mason="${CARGO_TARGET_DIR:-$PWD/target}/debug/mason"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/wt/src" "$tmp/session"
policy="$tmp/session/edit_check.json"
write_policy() {
    printf '{"worktree":"%s","checks":[{"language":"rust","globs":["**/*.rs"],"command":["%s","--edition","2021","--check","--color","never","{file}"]}]}\n' \
        "$tmp/wt" "$1" >"$policy"
}
input=$(printf '{"tool_name":"Write","cwd":"%s","tool_input":{"file_path":"%s"}}' \
    "$tmp/wt" "$tmp/wt/src/lib.rs")
# One Write call: the PreToolUse hook, the write, the PostToolUse hook.
write() {
    printf '%s' "$input" | "$mason" hook edit-snapshot --policy "$policy"
    printf '%b' "$1" >"$tmp/wt/src/lib.rs"
    printf '%s' "$input" | "$mason" hook edit-check --policy "$policy"
}
fail() {
    echo "FAIL: $1: $2" >&2
    exit 1
}

echo "== a missing brace comes back as the parse error"
write_policy rustfmt
out=$(write 'mod elsewhere;\n\nfn main() {\n    if true {\n}\n')
case "$out" in
*'"hookEventName":"PostToolUse"'*) ;;
*) fail "no PostToolUse answer" "$out" ;;
esac
case "$out" in
*'src/lib.rs:'*'unclosed delimiter'*) ;;
*) fail "the parse error is not in the answer" "$out" ;;
esac
echo "$out"

echo "== an error that was already there, a fixed file and a missing tool are silent"
out=$(write 'mod elsewhere;\n\n// still open\nfn main() {\n    if true {\n}\n')
[ -z "$out" ] || fail "an old error was reported" "$out"
out=$(write 'fn   main()   {}\n')
[ -z "$out" ] || fail "a fixed file was reported" "$out"
write_policy mason-no-such-checker
out=$(write 'fn main() {\n')
[ -z "$out" ] || fail "a missing tool was not silent" "$out"

echo "== unit tests"
cargo test -q -p mason-pipeline --bin mason editcheck::
cargo test -q -p mason-definition --lib edit_check
cargo test -q -p mason-adapter-api --lib editcheck
cargo test -q -p mason-adapters --lib the_edit_check_hooks
echo "OK s1427"
