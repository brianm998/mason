#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 1575 exit test: the fail-first phase keeps running for own reds and for history picks.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo build -q --workspace --bins

echo "== 1. first_phase unit tests"
[ -n "${MASON_TESTS_ALREADY_RAN:-}" ] || cargo test -q -p mason-daemon --lib history_runs_first_within_the_pick 2>&1 | tail -3 | grep -q 'test result: ok'
echo "== 2. daemon integration"
[ -n "${MASON_TESTS_ALREADY_RAN:-}" ] || cargo test -q -p mason-daemon --test it a_historically_fragile_test_goes_red_in_the_first_phase 2>&1 | tail -3 | grep -q 'test result: ok'
echo "s1575 OK"
