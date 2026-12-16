#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2884 exit test: a split check keeps the shards the node finished when its other part fails as
# environmental, and hands only the rest to GitHub (decision 2637).
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib -- --exact node_split::tests::hand_over_gives_the_unfinished_shards
cargo test -q -p mason-daemon --test it -- --exact split_partial_node::finished_node_shards_are_kept_and_only_the_rest_run_on_github split_partial_node::a_red_finished_node_shard_still_fails_the_merged_check split_partial_node::an_environmental_node_failure_with_nothing_finished_is_still_the_checks
echo "s2884 OK"
