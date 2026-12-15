#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2888 exit test: JUnit and XCTest times reach Case.ms (decision 2641).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2888.md
cargo test -q -p mason-testing --test parsers -- --exact junit_keeps_each_cases_time_as_milliseconds
cargo test -q -p mason-testing --test parsers -- --exact a_skipped_junit_case_has_no_time
cargo test -q -p mason-testing --test parsers -- --exact xctest_lines_give_the_trailing_seconds_in_both_forms
cargo test -q -p mason-testing --test parsers -- --exact test_times_of_a_parsed_junit_document_are_the_timed_cases_only
echo "OK s2888"
