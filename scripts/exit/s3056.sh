#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s3056 exit test (decision 2809): the landing exit tier adds the scripts the exit-coverage map picks
# for the batch's changed files to its own, within the budget, highest failure count first; no map or
# a stale map leaves the own scripts only; a cargo-only script is never added; the exitcov shard
# spec carries no credential of its own.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it -- --exact landing_exit_map::map_picks_join_own_scripts landing_exit_map::no_map_or_stale_map_is_own_only landing_exit_map::budget_keeps_highest_failure_scripts landing_exit_map::cargo_credited_script_is_not_added
cargo test -q -p mason-daemon --lib -- --exact exitcov_job::tests::shard_push_uses_the_covmap_credentials
echo "s3056 passed"
