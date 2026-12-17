#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s3000 exit test: the task's own reds go first in each shard of the main run (decision 2752).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --lib -- --exact \
    suites::evidence::reuse_tests::a_task_with_no_own_reds_has_no_first_list_and_with_reds_it_is_the_reds
cargo test -q -p mason-daemon --lib -- --exact \
    suites::evidence::reuse_tests::the_first_list_goes_to_run_json_and_not_to_the_runners_environment
cargo test -q -p mason-daemon --lib -- --exact \
    suites::evidence::reuse_tests::a_red_round_narrows_only_when_the_pick_holds_its_reds
cargo test -q -p mason-daemon --lib -- --exact \
    report::tests::a_round_row_with_no_first_phase_time_still_reports
python3 -I scripts/tests/test_shard_first.py
echo "s3000 passed"
