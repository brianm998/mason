#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1462 exit test (reworked by decision 2752): the separate fail-first phase is gone; a round runs
# the suite once and the task's own reds go first inside each shard.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -p mason-daemon --test it a_red_round_runs_the_suite_once_and_records_no_first_phase -- --nocapture > /tmp/dbg.log 2>&1 &
sleep 200
(sudo -n apt-get install -y gdb >/tmp/apt.log 2>&1 || echo APTFAIL) ; P=$(pgrep -f 'target/debug/deps/it-[0-9a-f]' | head -1); gdb -p "$P" -batch -ex "thread apply all bt 14" > /tmp/diag.log 2>&1 || true
grep -E '^Thread|mason_daemon::|it::' /tmp/diag.log | grep -v 'std::\|core::' | sed 's/ at .*//;s/0x[0-9a-f]* in //' | cut -c1-120 | head -90 > /tmp/diag2.log
pkill -f 'it-[0-9a-f]' 2>/dev/null || true
echo "DIAG: $(tr '\n' '~' < /tmp/diag2.log | cut -c1-6000)" >&2
exit 1
for t in a_task_with_no_own_reds_has_no_first_list the_first_list_goes_to_run_json \
    a_red_round_narrows_only_when_the_pick_holds_its_reds; do
    cargo test -p mason-daemon --lib "$t" -- --quiet
done
cargo test -p mason-store --test store a_round_phase_row -- --quiet
echo "s1462 passed"
