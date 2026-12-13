#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# The test step's clippy suite (s778): `cargo clippy <packages> --all-targets -- -D warnings`
# reduced to one line, `test clippy_clean ... ok|FAILED`, with the first warnings printed before it.
# Arguments are cargo's package flags (`--workspace`, or `-p a -p b`).
# The repository is the working directory's, not the script's: a gate script runs from a read-only
# copy of the base commit (MASON_GATES, #2380).
cd "$(git rev-parse --show-toplevel)" || exit 1
# shellcheck source=scripts/lib-target-dir.sh
. "${MASON_GATES:-.}/scripts/lib-target-dir.sh"
out=$(mktemp)
trap 'rm -f "$out"' EXIT
if cargo clippy "$@" --all-targets -- -D warnings >"$out" 2>&1; then
    echo "test clippy_clean ... ok"
else
    grep -E -A6 '^(warning|error)' "$out" | head -60
    echo "test clippy_clean ... FAILED"
    exit 1
fi
