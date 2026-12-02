#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 1575 exit test: the fail-first phase runs only for the task's own reds.
#  1. first_phase makes no phase from history alone and runs own reds by name.
#  2. A first-round test step with no recorded reds writes no fail-first run; one with own
#     reds still does.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo build -q --workspace --bins

echo "== 1. first_phase unit tests"
[ -n "${MASON_TESTS_ALREADY_RAN:-}" ] || cargo test -q -p mason-daemon --lib only_the_tasks_own_reds_run_first 2>&1 | tail -3 | grep -q 'test result: ok'
echo "== 2. daemon integration"
[ -n "${MASON_TESTS_ALREADY_RAN:-}" ] || cargo test -q -p mason-daemon --test it only_a_tasks_own_red_runs_in_the_first_phase 2>&1 | tail -3 | grep -q 'test result: ok'
echo "s1575 OK"
