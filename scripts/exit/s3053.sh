#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s3053 exit test: tier budgets, the tests:list debt and the brake (decision 2806).
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib -- --exact affected::tests::the_change_tier_is_the_highest_of_its_paths_and_unplaced_without_a_manifest affected::tests::a_tier_budget_applies_to_a_c2_or_c3_change_only affected::tests::a_c3_change_defers_the_picks_past_two_minutes_in_rank_order impact_brake::tests::a_healthy_backstop_leaves_the_budget_on impact_brake::tests::each_condition_turns_the_budget_off_and_says_why impact_brake::tests::something_not_known_brakes_and_a_key_left_out_is_not_checked impact_brake::tests::a_green_full_test_turns_it_back_on_and_an_infrastructure_red_moves_nothing impact_brake::tests::staleness_is_a_rounded_up_percent
cargo test -q -p mason-definition --test testing_tables -- --exact impact_budget_takes_a_scalar_or_a_table_of_tiers an_unknown_impact_budget_tier_or_brake_key_is_an_error
cargo test -q -p mason-daemon --test it -- --exact impact_budget_debts::a_c3_change_over_budget_owes_one_tests_list_debt_with_the_deferred_names impact_budget_debts::a_whole_run_green_settles_it_and_a_red_one_does_not impact_budget_debts::a_c0_change_defers_nothing_and_a_brake_on_open_debts_runs_every_pick
echo "s3053 passed"
