#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# Stage 3031 exit test: the merged ci_local config test, the extended shard-width unit test and
# the ten harness self-tests run in one place (the `it` target). Each line names its tests exactly.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-landing --lib -- --exact config::tests::ci_local_reads_job_suites_and_rejects_malformed_tables
cargo test -q -p mason-daemon --lib -- --exact shard_width::tests::width_is_the_least_of_four_half_the_pool_and_the_free_units_and_at_least_one
cargo test -q -p mason-daemon --test it -- --exact support_selftests::the_floor_comes_from_the_variable_and_is_900_without_it support_selftests::a_wait_that_gives_up_names_the_floor_it_was_given support_selftests::a_wait_that_can_no_longer_succeed_stops_at_once support_selftests::a_wait_still_able_to_succeed_runs_to_its_deadline support_selftests::a_wait_that_succeeds_late_still_succeeds support_selftests::a_daemon_that_exited_is_named support_selftests::the_sample_is_deterministic support_selftests::consecutive_run_ids_cover_every_boundary support_selftests::different_run_ids_pick_different_samples support_selftests::crash_all_and_nightly_pick_everything
echo "s3031 OK"
