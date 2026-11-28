#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1070 exit test: runner units go landing, then by priority and the task's start, debt last (#1273); debts capped (decision 1059).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1070.md
cargo test -q -p mason-scheduler --test runner_order
cargo test -q -p mason-scheduler units_free_one_at_a_time_go_landing
cargo test -q -p mason-daemon --lib a_debt_of_eight_shards_runs_as_four
cargo test -q -p mason-daemon --lib a_runner_request_made_again_keeps
cargo test -q -p mason-daemon --lib a_debt_asking_again_asks_the_debt_cap
echo "OK s1070"
