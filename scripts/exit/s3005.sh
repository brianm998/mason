#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-store --test test_times -- --exact medians_by_host_keep_each_hosts_runs_and_fall_back_to_unknown the_slowest_list_has_one_entry_per_host old_test_times_rows_migrate_with_an_unknown_host
cargo test -q -p mason-store --test migration_lock
cargo test -q -p mason-daemon --lib -- --exact suites::narrow::shard_weight_tests::shards_balance_on_github_times_not_a_nodes report::tests::every_section_counts_a_small_synthetic_log
