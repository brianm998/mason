#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2940 exit test: long test filter lists split into runs; module prefixes are exact.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --lib affected::tests::a_list_too_long_to_carry_is_split_into_runs -- --exact
cargo test -q -p mason-daemon --lib affected::tests::a_list_needing_more_than_the_most_runs_runs_the_binary_whole -- --exact
cargo test -q -p mason-daemon --lib affected::tests::a_prefix_that_another_module_contains_is_not_used -- --exact
cargo test -q -p mason-daemon --lib affected::tests::a_prefix_nothing_else_contains_is_still_used -- --exact
cargo test -q -p mason-daemon --lib affected::tests::thirty_thousand_characters_render_as_three_lines_with_each_name_once -- --exact
cargo test -q -p mason-daemon --lib affected::tests::render_orders_a_split_binary_and_a_whole_one_as_before -- --exact
cargo test -q -p mason-daemon --lib affected::tests::a_long_pick_folds_to_exact_prefixes_and_still_lists_every_picked_test -- --exact
echo "s2940 OK"
