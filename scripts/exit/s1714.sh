#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1714 exit test (decision 1704): a test step waiting for a GitHub runner is re-opened for a node's
# unit when that node has room, keeping its rank; a granted run, prefer = "github", a macOS suite
# on a node without Xcode and a suite the node refused lately do not move. Outcomes only, no
# timing assertions.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
run() {
  local pkg=$1 filter=$2 extra=${3:-}
  local out
  # shellcheck disable=SC2086
  out=$(cargo test -q -p "$pkg" $extra -- "$filter" 2>&1) || { echo "$out" >&2; echo "FAILED: $filter" >&2; exit 1; }
  echo "$out" | grep -q '1 passed' || { echo "$out" >&2; echo "FAILED: $filter did not run" >&2; exit 1; }
}
run mason-scheduler a_retargeted_waiter_keeps_its_place_and_a_granted_one_cannot_be_retargeted
run mason-daemon waiting_runner_requests_move_to_a_node_in_rank_order --lib
run mason-daemon a_run_moved_to_a_node_says_so_and_is_forgotten_with_the_run --lib
for t in \
  a_step_waiting_for_a_full_github_pool_moves_to_the_node_when_it_has_room \
  nothing_moves_when_nodes_prefer_github \
  a_macos_suite_moves_only_to_a_node_with_xcode \
  a_suite_the_node_refused_lately_does_not_move_to_it \
  a_run_already_granted_a_runner_is_not_moved_when_the_node_frees; do
  run mason-daemon "gha_hop::$t" "--test it"
done
