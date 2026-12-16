#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s3001 exit test: an exit-scripts run for no script is not dispatched, and its shards follow the
# selection (decision 2753).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --lib -- --exact suites::narrow::landing_exit_tests::exit_shards_follow_the_script_count
cargo test -q -p mason-daemon --lib -- --exact suites::narrow::landing_exit_tests::narrowed_exit_suites_are_sized_to_the_list
cargo test -q -p mason-daemon --lib -- --exact jobs::tests::an_exit_split_has_one_shard_per_script
cargo test -q -p mason-daemon --lib -- --exact jobs::tests::an_exit_check_plan_skips_only_an_empty_selection
echo "s3001 ok"
