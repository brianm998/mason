#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2913 exit test: a queue filled past the `tasks` threshold makes the landing card offer a
# testing pause and name the threshold that tripped; the options view lists counts and
# important tasks per set kind (#2814).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it -- --exact testing_pause_view::a_queue_over_the_threshold_offers_a_testing_pause_with_the_reason testing_pause_view::an_active_pause_shows_its_counts_and_is_not_offered_again testing_pause_view::the_options_list_counts_and_important_tasks_per_set_kind
