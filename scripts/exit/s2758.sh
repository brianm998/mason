#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2758 exit test: a node running more jobs than the broker holds is listed by job, with the gap
# line, in the daemon's views and in what `mason resources` prints (decision 2533).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2758.md
out=$(cargo test -p mason-pipeline --bin mason -- a_node_that_runs_more_than_the_broker_holds 2>&1) || { echo "$out"; exit 1; }
echo "$out" | grep -q "a_node_that_runs_more_than_the_broker_holds_lists_its_jobs_and_the_gap ... ok" || { echo "$out"; exit 1; }
out=$(cargo test -p mason-daemon --test it -- node_jobs_vs_broker 2>&1) || { echo "$out"; exit 1; }
echo "$out" | grep -q "test result: ok. 2 passed" || { echo "$out"; exit 1; }
echo "OK s2758"
