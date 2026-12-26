#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2239 exit test: the fold re-check test passes in its own process while landing tests run beside it.
# The tests beside it are a short list, not the `landing` filter, which ran past the script limit (#3830).
set -euo pipefail
cd "$(dirname "$0")/../.."
beside=(
  landing::a_lint_clean_batch_lands
  landing::a_flaky_red_passes_on_the_rerun
  landing::a_base_move_that_would_turn_the_suite_red_lands_the_batch_and_owes_the_suite
  landing::three_tasks_in_two_batches_are_verified_in_one_cycle
  landing_moved_base::a_verified_batch_whose_base_moves_on_a_file_it_touches_is_built_not_tested_again_and_owes_the_suite
  landing_steps::a_green_batch_passes_through_its_planned_steps_in_order_and_ends_landed
)
cargo test -p mason-daemon --test fold_recheck_beats --no-run
cargo test -p mason-daemon --test it --no-run
log=$(mktemp "${TMPDIR:-/tmp}/mason-s2239.XXXXXX")
trap 'rm -f "$log"' EXIT
for i in 1 2 3; do
  cargo test -p mason-daemon --test it -- --exact "${beside[@]}" >"$log" 2>&1 &
  pid=$!
  cargo test -p mason-daemon --test fold_recheck_beats
  wait "$pid" || true
  # `--exact` on a name that no longer exists runs nothing and exits 0.
  if ! grep -q " ${#beside[@]} passed;" "$log"; then
    tail -n 60 "$log"
    echo "s2239 FAIL: run $i did not pass all ${#beside[@]} landing tests"
    exit 1
  fi
done
echo "s2239 ok"
