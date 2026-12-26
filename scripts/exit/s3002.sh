#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s3002 exit test: a failed test is retried once in place by scripts/test-shard.py and the daemon
# reads that mark (#2877, decision 2754). Both halves must print a passing line.
set -euo pipefail
cd "$(dirname "$0")/../.."

echo "== scripts/test-shard.py retry over a fixture crate"
out=$(python3 -I scripts/tests/test_shard_retry.py 2>&1) || { echo "$out" >&2; exit 1; }
echo "$out"
echo "$out" | grep -q '^OK' || { echo "FAILED: no OK line from test_shard_retry.py" >&2; exit 1; }

if [ -z "${MASON_TESTS_ALREADY_RAN:-}" ]; then
echo "== daemon reads the marks"
out=$(cargo test -q -p mason-daemon --lib -- --exact \
    suites::in_place_tests::a_pass_in_place_is_flaky_and_dispatches_nothing \
    suites::in_place_tests::a_fail_in_place_is_red_and_dispatches_nothing \
    suites::in_place_tests::no_mark_dispatches_as_before \
    suites::in_place_tests::a_mix_dispatches_only_the_unmarked \
    suites::in_place_tests::a_name_marked_both_ways_is_failed \
    suites::in_place_tests::an_own_test_that_passed_in_place_is_still_rerun_own_reruns_times 2>&1) \
    || { echo "$out" >&2; exit 1; }
echo "$out"
echo "$out" | grep -q '6 passed' || { echo "FAILED: not all 6 daemon tests passed" >&2; exit 1; }
fi
echo "ok: in-place retry"
