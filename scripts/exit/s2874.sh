#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2874 exit test: tests the coverage map never measured run with the pick of their binary.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib affected:: -- --exact \
  affected::tests::a_test_the_map_never_measured_runs_with_the_pick_of_its_binary \
  affected::tests::a_binary_the_change_does_not_reach_does_not_run_its_unmeasured_tests \
  affected::tests::measured_and_pending_tests_are_not_named_twice \
  affected::tests::unmeasured_tests_of_a_directory_target_carry_their_module \
  affected::tests::unmeasured_tests_stay_in_the_filter_whatever_the_budget \
  affected::tests::by_item_off_and_on_name_the_same_unmeasured_tests
echo "s2874 passed"
