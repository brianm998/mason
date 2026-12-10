#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2286 exit test (#2258): a narrowed landing batch shows "N of ~M", a count past the whole suite
# keeps its total and warns, a multi-group command says which group runs, and the batch's
# expected totals survive a store reopen. Each test runs by its exact name: a missing one fails.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
for t in \
  batch_progress::tests::a_narrowed_run_counts_against_its_selections_expected_total \
  batch_progress::tests::a_count_past_the_whole_suite_keeps_its_total_and_warns \
  batch_progress::tests::a_two_group_command_says_which_group_runs \
  batch_progress::tests::a_batch_plan_survives_a_store_reopen \
  targettimes::tests::counts_per_executable_include_what_a_filter_left_out \
  targettimes::tests::a_narrowed_selection_is_sized_from_recorded_targets_and_names \
  views::batch_state_tests::a_count_past_the_whole_suite_raises_the_batch_to_warn; do
  out=$(cargo test -q -p mason-daemon --lib "$t" -- --exact 2>&1) || {
    echo "$out" | tail -40
    echo "FAIL s2286: $t is red"
    exit 1
  }
  if ! echo "$out" | grep -q "test result: ok. 1 passed"; then
    echo "$out" | tail -20
    echo "FAIL s2286: $t did not run (missing or renamed)"
    exit 1
  fi
done
echo "s2286: ok"
