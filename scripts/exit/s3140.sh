#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s3140 (#2912): landing batches, debt runs and ledger reruns read the per-test evidence store.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --lib -- --exact suites::evidence::landing_credit_tests::a_rerun_on_the_same_tree_leaves_out_the_passes_and_runs_the_one_that_failed
cargo test -q -p mason-daemon --lib -- --exact suites::evidence::landing_credit_tests::a_known_red_name_is_run_whatever_a_row_says
cargo test -q -p mason-daemon --lib -- --exact suites::evidence::landing_credit_tests::a_suite_whose_every_test_is_credited_is_not_run_and_says_so
cargo test -q -p mason-daemon --test it -- --exact evidence_landing::the_rerun_of_a_red_batch_skips_the_first_runs_passes_minus_its_failures
