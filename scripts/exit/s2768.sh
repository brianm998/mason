#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2768 exit test (#2789): the real runner, with no script selected and a budget, prints one NONE
# line and the zero summary and exits 0. (The daemon side, a NONE run judged NotSelected whatever
# its exit status, is the unit test a_none_run_with_zero_counts_is_none_whatever_its_exit_status.)
# Outcomes only.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
repo=$PWD
tmp=$(mktemp -d /tmp/mason-s2768.XXXXXX)
trap 'rm -rf "$tmp"' EXIT
fail() { echo "s2768 FAIL: $*" >&2; exit 1; }
cd "$tmp"
git init -q -b main .
mkdir -p scripts/exit
cp "$repo/scripts/run-changed-exit-scripts.sh" "$repo/scripts/cargo-only.sh" scripts/
unset MASON_EXIT_SHARD MASON_EXIT_CACHE
out=$(MASON_RUN_BUDGET_S=5400 MASON_EXIT_ONLY='scripts/exit/(none)' bash scripts/run-changed-exit-scripts.sh) || fail "red with no script: $out"
[ "$(printf '%s\n' "$out" | grep -c '^NONE$')" = 1 ] || fail "no single NONE line: $out"
printf '%s\n' "$out" | grep -q '0 passed, 0 failed, 0 not run' || fail "no zero summary: $out"
echo "s2768 OK"
