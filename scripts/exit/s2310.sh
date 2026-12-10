#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2310 exit test: a full GitHub pool that drains behind an urgent task is an overloaded:slots
# note, not a warning; past the drain time, with no grants, without an urgent holder or beside a
# CPU-gate wait it stays a warning. The daemon names urgent tasks only from open GitHub runs.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^Summary: ' docs/stages/s2310.md
cargo test -q -p mason-core --lib -- health::tests::a_full_pool_draining_behind_an_urgent_task_is_a_note health::tests::a_pool_wait_past_the_drain_time_or_without_grants_is_a_warning health::tests::without_an_urgent_holder_or_with_a_cpu_wait_the_pool_stays_a_warning health::tests::a_step_queued_for_a_runner_pool_is_not_stuck_task health::tests::one_wait_is_one_finding
cargo test -q -p mason-daemon --lib -- remote_runs::tests::on_github_of_counts_only_open_github_runs
echo "OK s2310"
