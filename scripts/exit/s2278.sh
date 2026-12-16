#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2278 exit test: a first outside landing failure starts no diagnosis and is retried, a
# second identical one is diagnosed, and an outside card that files a ticket and retries does not
# hold the retry. This script checks that the `it` module is wired in and its tests exist; it
# does not build or run them. The cargo-workspace suite runs them (the change edits that module).
# A cold build of the daemon's `it` binary inside this script overran the 900 s script limit on
# marmot in two test steps, while the tests themselves take about 30 s.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
f=crates/daemon/tests/it/auto_retry_outside_landing.rs
fail() { echo "s2278 FAILED: $*" >&2; exit 1; }
[ -f "$f" ] && grep -Fxq 'mason_it_modules::it_modules!();' crates/daemon/tests/it/main.rs || fail "module is not registered"
grep -q 'fn a_first_outside_landing_failure_is_retried_with_no_diagnosis()' "$f" || fail "first-failure test missing"
grep -q 'fn a_second_identical_outside_landing_failure_starts_a_diagnosis()' "$f" || fail "second-failure test missing"
grep -q 'fn an_outside_card_that_files_a_ticket_and_retries_does_not_hold_the_retry()' crates/daemon/src/diagcause.rs \
  || fail "held unit test missing"
echo "s2278 passed"
