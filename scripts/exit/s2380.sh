#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2380 exit test: skip debts settle from the landing batch's whole run and from a red that is
# not the task's, and the one whose red is the task's own stays open. A fixture store holds three
# debts: landed whole-green, red only on a known red, red on the task's own test.
set -euo pipefail
cd "$(dirname "$0")/../.."

run() {
    local pkg=$1 bin=$2 name=$3
    echo "== $name"
    out=$(cargo test -q -p "$pkg" --test "$bin" "$name" -- --exact 2>&1) || { echo "$out" >&2; echo "FAILED: $name" >&2; exit 1; }
    echo "$out" | grep -qE '^test result: ok\. 1 passed' || { echo "$out" >&2; echo "FAILED (did not run): $name" >&2; exit 1; }
}

for t in \
    a_debt_whose_landing_batch_ran_the_suite_whole_and_green_settles \
    a_red_only_on_a_known_red_settles \
    a_red_on_a_test_the_task_touched_stays_open_however_often_it_repeats \
    three_reds_on_the_same_tests_stop_the_retries_and_raise_one_line
do
    run mason-daemon it "debt_settle::$t"
done

echo "s2380 OK"
