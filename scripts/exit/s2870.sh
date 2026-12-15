#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2870 exit test: a build directory of a full-workspace build is pruned, not wiped (decisions 0561
# and 1785, amended 2026-12-15). The hard bound is 8 MB; under it stale sets are pruned.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --lib -- --exact taskcache::tests::a_two_point_four_megabyte_directory_is_pruned_not_renamed
cargo test -q -p mason-daemon --lib -- --exact taskcache::tests::over_the_hard_bound_is_renamed_without_a_prune_and_at_it_is_pruned
cargo test -q -p mason-daemon --lib -- --exact taskcache::tests::pruning_a_large_live_directory_keeps_the_newest_set
cargo test -q -p mason-daemon --lib -- --exact taskcache::tests::the_bound_is_above_a_live_workspace_and_below_a_stall
cargo test -q -p mason-daemon --lib -- --exact node_builddirs::tests::a_two_point_four_megabyte_slot_is_pruned_and_reported
cargo test -q -p mason-daemon --lib -- --exact node_builddirs::tests::the_report_line_says_the_size_and_what_was_done
cargo test -q -p mason-daemon --lib -- --exact node_builddirs::tests::oversized_deps_is_renamed_aside_not_listed
cargo test -q -p mason-daemon --lib -- --exact node_builddirs::tests::keeps_newest_set_and_the_rlib
echo "OK s2870"
