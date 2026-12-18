#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2954 exit test: a fast track (`tests:all` debt) skips test suites but keeps `compile_only`
# ones, and a compile_only suite that reads test results is refused (task #2952).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-definition --test testing_tables -- --exact compile_only_parses_and_is_refused_on_a_suite_that_reads_test_results
cargo test -q -p mason-daemon --test it -- fast_track_compile::
