#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1619 exit test: debts that could never close do. A CI debt is judged by its own ref's
# runs, a tried CI debt is retried after the backoff, a canceled unlanded task's debts and
# a no-effect step debt close as moot. Recorded GitHub responses and real daemons on a
# local bare repository; no network.
set -euo pipefail
cd "$(dirname "$0")/../.."

run() {
    local pkg=$1 bin=$2 name=$3
    echo "== $name"
    out=$(cargo test -q -p "$pkg" --test "$bin" "$name" -- --exact 2>&1) || { echo "$out" >&2; echo "FAILED: $name" >&2; exit 1; }
    echo "$out" | grep -qE '^test result: ok\. 1 passed' || { echo "$out" >&2; echo "FAILED (did not run): $name" >&2; exit 1; }
}

for t in \
    a_debts_own_green_run_is_not_spoiled_by_other_refs_or_an_earlier_attempt \
    a_debts_own_red_run_is_red_and_a_run_not_started_yet_is_pending \
    the_floor_is_the_newest_run_on_the_ref
do
    run mason-adapters github "$t"
done

for t in \
    a_tried_ci_debt_is_picked_again_once_the_backoff_has_passed_and_not_before \
    canceling_an_unlanded_task_closes_its_debts_as_moot_and_a_revive_leaves_no_skip \
    a_canceled_task_whose_commit_is_on_the_base_keeps_its_debts \
    an_open_step_debt_with_no_effect_is_closed_as_moot
do
    run mason-daemon it "debt_moot::$t"
done

echo "s1619 OK"
