#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2862 exit test: a covmap run cut at its limit keeps the shards that finished, the shard job
# ends by itself and leaves no test child, the map no longer expires, and two failures alert.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib -- --exact \
  covmap::tests::a_run_cut_at_its_limit_keeps_the_shards_that_finished \
  covmap::tests::a_run_that_exited_non_zero_keeps_the_shard_files_it_left \
  covmap::tests::two_failures_alert_and_a_partial_map_clears_them \
  covmap::tests::a_map_of_any_age_loads_and_still_raises_the_stale_alert \
  covmap::tests::the_exit_runner_budget_tests_are_not_measured \
  covmap::tests::repeated_failures_raise_an_alert_that_says_how_old_the_map_is \
  remote::tests::a_run_cancelled_at_its_limit_writes_the_result_files_its_artifact_holds \
  remote::tests::a_cut_run_writes_the_finished_shards_result_files_into_the_checkout
cargo test -q -p mason-daemon --test it -- --exact \
  covmap_shard_exit::the_job_ends_by_itself_and_leaves_no_child_a_test_moved_to_its_own_session \
  covmap_shard_exit::a_test_over_the_limit_that_ignores_sigterm_and_has_a_child_in_a_new_session_is_pending
echo "s2862 OK"
