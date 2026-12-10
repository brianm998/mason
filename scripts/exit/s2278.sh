#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2278 exit test: a first outside landing failure starts no diagnosis and is retried, a
# second identical one is diagnosed, and an outside card that files a ticket and retries does not
# hold the retry. The module and its tests must exist (checked always). The cargo part runs only
# when the cargo suite did not run beside this script (MASON_TESTS_ALREADY_RAN, #1291): built cold
# on its own it overran the 900 s script limit, and the cargo suite runs these tests anyway.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
f=crates/daemon/tests/it/auto_retry_outside_landing.rs
fail() { echo "s2278 FAILED: $*" >&2; exit 1; }
grep -q '^mod auto_retry_outside_landing;' crates/daemon/tests/it/main.rs || fail "module not in it/main.rs"
grep -q 'fn a_first_outside_landing_failure_is_retried_with_no_diagnosis()' "$f" || fail "first-failure test missing"
grep -q 'fn a_second_identical_outside_landing_failure_starts_a_diagnosis()' "$f" || fail "second-failure test missing"
grep -q 'fn an_outside_card_that_files_a_ticket_and_retries_does_not_hold_the_retry()' crates/daemon/src/diagcause.rs \
  || fail "held unit test missing"
if [ -z "${MASON_TESTS_ALREADY_RAN:-}" ]; then
  out=$(cargo test -q -p mason-daemon --test it -- auto_retry_outside_landing:: 2>&1) || { echo "$out" | tail -30 >&2; fail "it tests red"; }
  echo "$out" | grep -q 'test result: ok. 2 passed' || { echo "$out" | tail -10 >&2; fail "expected 2 it tests to run"; }
fi
echo "s2278 passed"
