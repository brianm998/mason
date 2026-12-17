#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# #1972 exit test: a flexible grant too short for a split suite is not pushed.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --lib -- a_split_run_whose_lease_was_granted_one_unit_is_not_pushed the_test_steps_exit_scripts_split_carries_the_shards_it_wanted the_fewest_runners_is_half_the_shards
cargo test -q -p mason-daemon --test it -- a_four_shard_suite_granted_one_unit_waits_and_starts_once_two_are_free
echo "s1746: ok"
