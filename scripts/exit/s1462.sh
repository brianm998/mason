#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1462 exit test (reworked by decision 2752): the separate fail-first phase is gone; a round runs
# the suite once and the task's own reds go first inside each shard.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -p mason-daemon --test it a_red_round_runs_the_suite_once_and_records_no_first_phase -- --nocapture > /tmp/dbg.log 2>&1 &
sleep 170
pkill -f 'it-[0-9a-f]' 2>/dev/null || true
echo "DIAG: $(grep -a 'DBG' /tmp/dbg.log | tr '\n' '~' | cut -c1-3000)" >&2
exit 1
for t in a_task_with_no_own_reds_has_no_first_list the_first_list_goes_to_run_json \
    a_red_round_narrows_only_when_the_pick_holds_its_reds; do
    cargo test -p mason-daemon --lib "$t" -- --quiet
done
cargo test -p mason-store --test store a_round_phase_row -- --quiet
echo "s1462 passed"
