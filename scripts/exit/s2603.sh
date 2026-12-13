#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2603 exit test: Codex usage windows from session files (decision 2378).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2603.md
out=$(cargo test -q -p mason-adapters --lib codex::tests:: 2>&1) || { echo "$out"; exit 1; }
for t in a_weekly_only_session_reading_gives_one_seven_day_window \
  two_windows_map_by_length_not_slot \
  a_reached_limit_blocks_its_window_until_its_reset \
  a_missing_or_bad_session_file_gives_no_usage_and_keeps_the_outcome \
  a_subscription_lists_its_windows_and_an_api_account_none; do
  # A listed test that does not exist is a failure, not a silent skip.
  list=$(cargo test -q -p mason-adapters --lib codex::tests::"$t" -- --exact 2>&1) || { echo "$list"; echo "FAIL $t"; exit 1; }
  case "$list" in *"1 passed"*) ;; *) echo "$list"; echo "MISSING $t"; exit 1 ;; esac
done
d=$(cargo test -q -p mason-daemon --lib a_subscription_codex_account_reports_usage_windows 2>&1) || { echo "$d"; exit 1; }
case "$d" in *"1 passed"*) ;; *) echo "$d"; echo "MISSING daemon usage test"; exit 1 ;; esac
echo "OK s2603"
