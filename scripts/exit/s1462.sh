#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1462 exit test (reworked by decision 2752): the separate fail-first phase is gone; a round runs
# the suite once and the task's own reds go first inside each shard.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
# The daemon under test must not inherit the MASON_* of the run that runs this script.
unset $(env | sed -n 's/^\(MASON_[A-Za-z0-9_]*\)=.*/\1/p')
cargo test -p mason-daemon --test it a_red_round_runs_the_suite_once_and_records_no_first_phase -- --quiet
for t in a_task_with_no_own_reds_has_no_first_list the_first_list_goes_to_run_json \
    a_red_round_narrows_only_when_the_pick_holds_its_reds; do
    cargo test -p mason-daemon --lib "$t" -- --quiet
done
cargo test -p mason-store --test store a_round_phase_row -- --quiet
echo "s1462 passed"
