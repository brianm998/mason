#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s3003 exit test (#2893): the light suites start beside cargo-workspace in the test step.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --lib -- --exact suites::run::light_beside_tests::light_beside_picks_the_suites_that_need_nothing_of_the_cargo_run suites::run::light_beside_tests::light_beside_picks_nothing_without_a_cargo_suite_to_run
cargo test -q -p mason-daemon --test it -- --exact suites_beside::fmt_runs_beside_cargo_workspace_and_the_step_is_green_with_both suites_beside::a_red_fmt_beside_cargo_workspace_makes_the_step_red_and_cargo_workspace_is_still_recorded suites_beside::a_cargo_workspace_that_ends_red_stops_a_gated_fmt_and_the_step_ends
