#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# The `build` run_check (#1669): compile the tests of the given packages, then clippy over the
# same packages. No test is run. Arguments are cargo's package flags (`--workspace`, or
# `-p a -p b`). Two result lines, `test build_clean ... ok|FAILED` and `test clippy_clean ...
# ok|FAILED`, with the first errors printed before a failure.
# The repository is the working directory's, not the script's: a gate script runs from a read-only
# copy of the base commit (MASON_GATES, #2380).
cd "$(git rev-parse --show-toplevel)" || exit 1
# shellcheck source=scripts/lib-target-dir.sh
. "${MASON_GATES:-.}/scripts/lib-target-dir.sh"
out=$(mktemp)
trap 'rm -f "$out"' EXIT
rc=0
if cargo build --tests "$@" >"$out" 2>&1; then
    echo "test build_clean ... ok"
else
    grep -E -A6 '^(warning|error)' "$out" | head -60
    echo "test build_clean ... FAILED"
    exit 1
fi
if cargo clippy "$@" --all-targets -- -D warnings >"$out" 2>&1; then
    echo "test clippy_clean ... ok"
else
    grep -E -A6 '^(warning|error)' "$out" | head -60
    echo "test clippy_clean ... FAILED"
    rc=1
fi
exit $rc
