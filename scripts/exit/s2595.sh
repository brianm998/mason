#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2595 exit test (decision 2370): node room counts what the node runs; broker units no job holds
# are released after the grace; a step whose suite runs on GitHub gives back its node unit; a
# queued GitHub run no runner picked up moves to a node with room and a started run does not.
# Real daemon with a seeded 2-slot node and a full GitHub pool (the same rig as s1714). Outcomes
# only, no timing assertions: the clock is injected.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
run() {
  local pkg=$1 filter=$2 extra=${3:-}
  local out
  # shellcheck disable=SC2086
  out=$(cargo test -q -p "$pkg" $extra -- "$filter" 2>&1) || { echo "$out" >&2; echo "FAILED: $filter" >&2; exit 1; }
  echo "$out" | grep -q '1 passed' || { echo "$out" >&2; echo "FAILED: $filter did not run" >&2; exit 1; }
}
for t in \
  holds_with_no_job_on_the_node_are_released_after_the_grace_and_a_waiting_request_moves \
  a_surplus_that_goes_away_starts_its_grace_again \
  a_node_running_jobs_the_broker_does_not_count_has_no_room_for_them \
  a_step_whose_suite_runs_on_github_gives_back_its_node_unit \
  free_units_are_the_smaller_of_the_brokers_and_the_nodes; do
  run mason-daemon "node_room::$t" "--test it"
done
for t in \
  a_queued_run_no_runner_picked_up_moves_to_a_node_with_room \
  a_queued_run_stays_on_github_while_no_node_has_room \
  a_run_a_runner_started_is_never_moved_to_a_node; do
  run mason-daemon "$t" --lib
done
