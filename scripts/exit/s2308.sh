#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2308 exit test: neither the CI-log reader nor the regex parser takes `a::b` from a
# failing test's captured output or a doc-test line.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
[ -z "${MASON_TESTS_ALREADY_RAN:-}" ] || exit 0
cargo test -q -p mason-core --lib signatures_skip_a_failing_tests_captured_output 2>&1 | tail -5 | grep -q 'test result: ok. 1 passed'
cargo test -q -p mason-testing --lib a_doc_test_line_is_not_recorded_under_its_items_path 2>&1 | tail -5 | grep -q 'test result: ok. 1 passed'
