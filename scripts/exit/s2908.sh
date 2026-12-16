#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# The nightly full test: a latest start (`max_defer`), a cut-off run's card, red tickets through
# one function, same-tree skip, and exit-script shards sized from the weights (#2898).
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it nightly_latest_start::a_deferred_full_test_starts_once_max_defer_has_passed_since_it_was_due -- --exact
cargo test -q -p mason-daemon --test it nightly_latest_start::a_cut_off_run_files_no_ticket_and_one_card -- --exact
cargo test -q -p mason-daemon --test it nightly_latest_start::a_red_run_files_its_tickets_by_the_one_function_every_trigger_uses -- --exact
cargo test -q -p mason-daemon --test it nightly_latest_start::the_shard_count_follows_the_weights_between_10_and_40 -- --exact
cargo test -q -p mason-core --lib full_test::tests::a_different_commit_with_the_same_tree_is_not_started -- --exact
cargo test -q -p mason-core --lib full_test::tests::a_cut_off_run_does_not_stop_the_next_one -- --exact
cargo test -q -p mason-daemon --lib schedule::tests::max_defer_is_read_on_a_ci_schedule_only -- --exact
cargo test -q -p mason-daemon --lib ci_schedule::share_tests::a_run_deferred_for_max_defer_starts_late -- --exact
cargo test -q -p mason-daemon --lib ci_schedule::share_tests::without_max_defer_the_deferral_is_unchanged -- --exact
cargo test -q -p mason-daemon --lib ci_schedule::cut_off_tests::one_cut_off_run_raises_one_card_and_two_in_a_row_an_alert -- --exact
