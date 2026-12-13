#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2662 exit test: a run that was cut off is never green (decision 2437).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2662.md
cargo test -q -p mason-testing --lib a_run_that_was_cut_off_is_never_baseline_quarantined_or_flaky
cargo test -q -p mason-daemon --lib a_run_cut_off_by_the_runner_or_stalled_is_not_a_finished_run
cargo test -q -p mason-daemon --lib a_wave_cut_off_at_its_limit_ends_the_whole_split_as_timed_out
cargo test -q -p mason-daemon --test it -- landing_cutoff_not_green::
echo "OK s2662"
