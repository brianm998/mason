#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1408 exit test: a ledgered test whose wait can never succeed is re-run after a landing with
# the short test-wait floor, even over an inherited 900, and the entry stays ledgered; the run's
# wall time is in the report.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1408.md
if [ -z "${MASON_TESTS_ALREADY_RAN:-}" ]; then
  cargo test -q -p mason-daemon --lib -- ledger_floor_tests every_section_counts_a_small_synthetic_log
  # The test asserts the entry stays and prints the run log's floor lines.
  out=$(env -u MASON_LEDGER_MIN_WAIT_S MASON_TEST_MIN_WAIT_S=900 cargo test -q -p mason-daemon --test it -- \
    --exact testing::the_ledger_rerun_has_the_short_floor_and_a_wait_that_cannot_succeed_stays_ledgered --nocapture 2>&1) \
    || { printf '%s\n' "$out"; exit 1; }
  printf '%s\n' "$out"
  grep -q 'ledger run log: # MASON_TEST_MIN_WAIT_S=120' <<<"$out"
fi
echo "OK s1408"
