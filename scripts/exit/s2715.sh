#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# Verify node shard execution, failure aggregation, and replay of retained results.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -p mason-daemon --test nodes a_sharded_suite_on_a_node_runs_every_shard_once_and_a_red_one_makes_it_red -- --exact
cargo test -p mason-daemon --test nodes a_replay_takes_the_kept_results_of_a_split_run -- --exact
