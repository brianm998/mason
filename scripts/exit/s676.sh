#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s676 exit test: the landing fast-tier tests pass five runs in a row.
set -euo pipefail
cd "$(dirname "$0")/../.."
for i in 1 2 3 4 5; do
    echo "== run $i"
    cargo test -q -p mason-daemon --test it -- --exact landing_fast_tier::a_skipped_batch_whose_merge_breaks_a_unit_test_is_parked_naming_that_test &&
    cargo test -q -p mason-daemon --test it -- --exact landing_fast_tier::a_skipped_batch_whose_unit_tests_pass_lands_and_a_batch_with_testing_does_not_run_the_tier &&
    cargo test -q -p mason-daemon --test it -- --exact landing_fast_tier::an_immune_batch_runs_no_test_tier_and_lands_what_the_fast_tier_would_have_parked || { echo "FAILED: run $i" >&2; exit 1; }
done
