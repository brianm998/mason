#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 1575 exit test: the task's own reds go first in the main run (decision 2752).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo build -q --workspace --bins

echo "== 1. first list unit tests"
[ -n "${MASON_TESTS_ALREADY_RAN:-}" ] || cargo test -q -p mason-daemon --lib a_task_with_no_own_reds_has_no_first_list 2>&1 | tail -3 | grep -q 'test result: ok'
echo "== 2. daemon integration"
[ -n "${MASON_TESTS_ALREADY_RAN:-}" ] || cargo test -q -p mason-daemon --test it a_red_round_runs_the_suite_once_and_records_no_first_phase 2>&1 | tail -3 | grep -q 'test result: ok'
echo "s1575 OK"
