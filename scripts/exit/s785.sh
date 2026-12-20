#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s785 exit test (rewritten for decision 1658, which replaced the word rules s785 and s1089 tested):
# an edit selects exit scripts only through measurement. The rules run as the daemon's unit tests:
# a changed function selects the scripts that executed it; a hunk outside the known functions
# selects the scripts that executed the file; comment and blank hunks and docs select nothing; a
# mod/use hunk or a new source file selects the scripts that touched that crate (decision 2335); a
# file a script opened selects it; build inputs select what their crate reaches; no map runs every
# script. No module stem, crate name or test name is matched against script text.
set -euo pipefail
cd "$(dirname "$0")/../.."
for t in \
  a_changed_function_selects_the_scripts_that_executed_it \
  a_hunk_outside_the_known_functions_selects_every_script_that_ran_the_file \
  comment_and_blank_hunks_select_nothing \
  a_use_or_mod_hunk_picks_the_scripts_that_touched_the_crate \
  a_new_file_selects_its_crates_scripts_and_a_deleted_one_its_runners \
  a_file_a_script_opened_selects_it_and_docs_nothing_else_do \
  build_inputs_select_what_their_crate_reaches_and_the_root_ones_everything \
  no_map_runs_every_script_and_says_so; do
  out=$(cargo test -q -p mason-daemon --lib -- --exact "exitcov::tests::$t" 2>&1) || { echo "$out" >&2; echo "FAILED: $t" >&2; exit 1; }
  echo "$out" | grep -q '1 passed' || { echo "$out" >&2; echo "FAILED: $t did not run" >&2; exit 1; }
done
echo "s785 OK"
