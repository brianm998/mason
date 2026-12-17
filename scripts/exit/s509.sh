#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s509 exit test: a skipped-test batch runs the fast unit tier; a merge that breaks a unit test is parked naming it.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it -- --exact landing_fast_tier::a_skipped_batch_whose_merge_breaks_a_unit_test_is_parked_naming_that_test
cargo test -q -p mason-daemon --test it -- --exact landing_fast_tier::a_skipped_batch_whose_unit_tests_pass_lands_and_a_batch_with_testing_does_not_run_the_tier
cargo test -q -p mason-daemon --test it -- --exact landing_fast_tier::an_immune_batch_runs_no_test_tier_and_lands_what_the_fast_tier_would_have_parked
# The tier the project file declares is read, and the matrix test it covers passes.
cargo test -q -p mason-definition --test fast_tier
cargo test -q -p mason-engine --test matrix
echo "s509 OK"
