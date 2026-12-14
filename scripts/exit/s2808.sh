#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# A split check on a node waits for the slot of a shard that just ended instead of falling back.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -p mason-daemon --test nodes a_sharded_suite_on_a_node_runs_every_shard_once_and_a_red_one_makes_it_red -- --exact
cargo test -p mason-daemon --test nodes a_split_check_waits_for_the_slot_of_a_shard_that_just_ended -- --exact
