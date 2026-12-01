#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1462 exit test: a scripted task whose change breaks a historically fragile test gets its red
# from the first phase, before the whole suite runs; the phases and their record behave.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -p mason-daemon --test it a_historically_fragile_test_goes_red_in_the_first_phase -- --quiet
for t in the_riskiest_tests_rank_first history_runs_first_within_the_pick \
    a_red_in_the_first_phase_ends_the_round anything_but_a_red_runs_the_whole_pick \
    a_red_round_narrows_only_when_its_reds_run_first; do
    cargo test -p mason-daemon --lib "$t" -- --quiet
done
cargo test -p mason-store --test store a_round_phase_row -- --quiet
echo "s1462 passed"
