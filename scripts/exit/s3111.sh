#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s3111 (#2871): per-test evidence of daemon-run runs: store, recording, credit to retries, and
# test-shard.py's `skip`. Not cargo-only: it also runs a Python test.
set -euo pipefail
cd "$(dirname "$0")/../.."

if [ -z "${MASON_TESTS_ALREADY_RAN:-}" ]; then
cargo test -q -p mason-store --test test_greens -- --exact \
  credited_returns_greens_and_not_the_red \
  another_host_kind_tree_or_definition_credits_nothing \
  a_red_on_one_host_blocks_the_green_of_another \
  rows_past_the_retention_are_pruned \
  a_recorded_listing_is_read_back_per_key
cargo test -q -p mason-daemon --lib -- --exact \
  suites::evidence::credit_tests::a_narrowed_run_records_its_passes_and_its_reds \
  suites::evidence::credit_tests::known_red_quarantined_credited_and_flaky_names_write_no_green \
  suites::evidence::credit_tests::a_local_run_in_the_agents_worktree_writes_nothing \
  suites::evidence::credit_tests::an_exit_scripts_run_that_read_a_cache_writes_nothing \
  suites::evidence::credit_tests::a_whole_clean_run_records_its_executed_total_with_the_credited_ones \
  suites::evidence::credit_tests::a_retry_on_the_same_tree_skips_exactly_the_credited_names_and_a_new_tree_none \
  suites::evidence::credit_tests::a_suite_is_not_run_only_when_every_planned_name_is_credited_and_a_listing_is_recorded \
  suites::evidence::credit_tests::the_evidence_key_hashes_the_definitions_own_suite_not_a_filled_copy
cargo test -q -p mason-daemon --test it -- --exact \
  evidence_retry::the_second_run_on_a_tree_receives_the_first_runs_passed_names_as_its_skip_list \
  evidence_retry::a_test_seen_red_on_the_tree_runs_again
fi
python3 -I scripts/tests/test_shard_skip.py
