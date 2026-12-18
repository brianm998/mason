#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s552 exit test: a waiting exclusive request no longer idles free slots. With three long
# holders overrun, an exclusive request and waiters behind it, the waiters are granted with
# nothing finishing, and the exclusive request goes first once the holders end. A non-person
# `--exclusive` is bounded to all compile units.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-scheduler --test properties -- the_0922 holders_that_overran an_exclusive_request_gives_up
cargo test -q -p mason-daemon --test it -- --exact origin_rank::a_non_person_exclusive_request_becomes_all_compile_units
cargo test -q -p mason-daemon --test it -- --exact origin_rank::a_person_keeps_the_whole_machine_and_the_top_rank
cargo test -q -p mason-daemon --test it -- --exact origin_rank::the_owner_can_allow_exclusive_for_an_origin
cargo test -q -p mason-daemon --test it -- --exact origin_rank::a_person_goes_ahead_of_an_agent_that_asked_first
cargo test -q -p mason-daemon --test it -- --exact origin_rank::exclusive_settings_parse
cargo test -q -p mason-daemon --test it -- --exact origin_rank::a_task_s_exclusive_is_dropped_and_keeps_what_it_asked_for
cargo test -q -p mason-daemon --test it -- --exact origin_rank::an_origin_the_owner_allows_keeps_exclusive_even_for_task
cargo test -q -p mason-daemon --test it -- --exact origin_rank::a_task_run_past_the_limit_with_a_waiting_test_is_selected_for_stopping
cargo test -q -p mason-daemon --test it -- --exact origin_rank::an_update_lease_and_a_person_s_run_are_never_selected
cargo test -q -p mason-daemon --test it -- --exact origin_rank::a_develop_step_run_ranks_after_a_test_step_for_the_same_unit
cargo test -q -p mason-daemon --test it -- --exact origin_rank::the_hold_limit_setting_parses
echo "s552: ok"
