#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -p mason-daemon --test nodes -- \
  a_cancelled_job_is_run_again_here_and_the_node_cleans_up \
  a_check_in_flight_is_listed_under_its_host_until_it_ends \
  a_check_the_node_gives_back_runs_under_the_slot_its_task_holds
