#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2648 exit test: a landing batch's big narrowed pick is split within a bounded width (decision 2423).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2648.md
cargo test -q -p mason-daemon --test it -- landing_shard_width::
cargo test -q -p mason-daemon --lib shard_width::
cargo test -q -p mason-daemon --lib a_shell_expansion_is_not_an_unfilled_placeholder
cargo test -q -p mason-daemon --lib a_bounded_split_starts_two_of_four_shards_and_the_others_follow_in_a_second_run
cargo test -q -p mason-daemon --lib a_landing_pick_of_a_whole_crate_and_filtered_groups_with_no_time_is_split_and_capped
echo "OK s2648"
