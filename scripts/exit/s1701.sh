#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1701 exit test (decision 1691): a red full run whose commit develop has left is recorded as a
# red full test with its jobs, a cancelled one stays cut off, and finishing an older run leaves a
# newer open row open. Outcomes only, no timing assertions.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
for t in \
  a_red_run_superseded_by_a_moved_tip_is_a_finished_red_full_test_with_its_jobs \
  a_cancelled_run_still_ends_cut_off_and_says_why \
  finishing_the_older_run_leaves_a_newer_open_row_open; do
  out=$(cargo test -q -p mason-daemon --test it -- "$t" 2>&1) || { echo "$out" >&2; echo "FAILED: $t" >&2; exit 1; }
  echo "$out" | grep -q '1 passed' || { echo "$out" >&2; echo "FAILED: $t did not run" >&2; exit 1; }
done
