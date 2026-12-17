#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1582 exit test (decision 1572): a test step that selects both cargo-workspace and exit-scripts
# starts the exit-scripts run beside the cargo run, and settles its cargo-only scripts from the
# cargo run's results. Runs the unit tests that start both before either ends, and the runner test
# that defers a marked script.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --lib exit_scripts_start_beside_the_cargo_run_not_after_it
cargo test -q -p mason-daemon --lib a_red_cargo_run_stops_the_exit_run_beside_it_and_stays_red
cargo test -q -p mason-daemon --lib deferred_cargo_only_scripts_are_reported_from_the_cargo_result
cargo test -q -p mason-daemon --test exit_runner_budget a_cargo_only_script_is_deferred_and_never_run
echo "s1582 passed"
