#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2428 exit test (decision 2203): only executed tests are proof.
#  1. The real runner given no script prints `NONE`, not a PASS line.
#  2. The testing crate's verdict and parser tests (credited passes never count).
#  3. The daemon's tests: cargo_suite_ran, selected_executed, and the end-to-end module.
# Outcomes only, no timing assertions.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
fail() { echo "s2428 FAIL: $*" >&2; exit 1; }
tmp=$(mktemp -d /tmp/mason-s2428.XXXXXX)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/scripts/exit"
cp scripts/run-changed-exit-scripts.sh scripts/run-exit-scripts.sh scripts/cargo-only.sh "$tmp/scripts/"
out=$(cd "$tmp" && git init -q . && MASON_EXIT_ONLY='scripts/exit/(none)' bash scripts/run-changed-exit-scripts.sh) || fail "red with no script: $out"
[ "$(printf '%s\n' "$out" | grep -c '^NONE$')" = 1 ] || fail "no NONE line: $out"
printf '%s\n' "$out" | grep -q '^PASS' && fail "a PASS line with nothing run: $out"
out=$(cargo test -q -p mason-testing credit 2>&1) || { echo "$out" >&2; fail "testing crate"; }
out=$(cargo test -q -p mason-daemon --lib executed_proof_tests 2>&1) || { echo "$out" >&2; fail "daemon unit tests"; }
echo "$out" | grep -q '4 passed' || fail "unit tests did not run"
out=$(cargo test -q -p mason-daemon --test it selected_means_executed 2>&1) || { echo "$out" >&2; fail "selected_means_executed"; }
echo "$out" | grep -q '5 passed' || fail "selected_means_executed did not run"
echo "s2428 OK"
