#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1667 exit test (decision 1657): the exit-script coverage map.
#  1. The map holds per script its text hash, functions, files and opened files, and reads back.
#  2. A coverage export gives the executed functions and files; a strace log gives the repository
#     files a script opened and leaves out the compiler's and the build inputs.
#  3. Comments, blank lines and trailing blanks do not change a script's hash; code does.
#  4. The plan splits scripts over runners by weight; a merge carries unchanged entries over and
#     takes the re-measured ones.
#  5. `masond exitcov-request` asks the daemon for a map now, and a map is due when none exists,
#     one is asked for, or one is a day old with changes.
# Outcomes only, no timing assertions.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
for t in \
  exitcov::tests::a_map_round_trips \
  exitcov::tests::a_coverage_export_gives_executed_functions_and_files \
  exitcov::tests::a_trace_gives_the_tracked_files_a_script_opened_and_not_the_toolchains \
  exitcov::tests::comments_blank_lines_and_trailing_blanks_do_not_change_a_script_but_code_does \
  exitcov_job::tests::the_plan_splits_by_weight_heaviest_first_and_counts_runners_from_the_total \
  exitcov_job::tests::weights_files_are_read_with_measured_ones_winning \
  exitcov_job::tests::a_merge_keeps_what_is_not_measured_again_and_takes_what_is \
  exitcov_job::tests::a_map_is_due_when_none_exists_or_one_is_asked_for_or_a_day_old_with_changes \
  exitcov_job::tests::a_request_leaves_a_file_the_pass_looks_for; do
  out=$(cargo test -q -p mason-daemon --lib -- --exact "$t" 2>&1) || { echo "$out" >&2; echo "FAILED: $t" >&2; exit 1; }
  echo "$out" | grep -q '1 passed' || { echo "$out" >&2; echo "FAILED: $t did not run" >&2; exit 1; }
done
cargo build -q --features mason-daemon/test-config -p mason-daemon --bin masond
root=$(mktemp -d /tmp/mason-s1667.XXXXXX)
e2e_env "$root"
trap 'rm -rf "$root"' EXIT
target/debug/masond exitcov-request --data-dir "$root" | grep -q 'asked for an exit-script coverage map' || { echo "FAILED: no request was made" >&2; exit 1; }
[ -s "$root/exitcov/request" ] || { echo "FAILED: the request file is missing" >&2; exit 1; }
echo "s1667 OK"
