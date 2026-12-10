#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# Stage 2278 exit test: a first outside landing failure starts no diagnosis and is retried, a
# second identical one is diagnosed, and an outside card that files a ticket and retries does not
# hold the retry. Each line names one test by its full path, so a missing test matches nothing and fails.
# Cargo-only so the cargo suite answers it from its own build (a cold `it` build alone passed 900 s).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it -- auto_retry_outside_landing::a_first_outside_landing_failure_is_retried_with_no_diagnosis
cargo test -q -p mason-daemon --test it -- auto_retry_outside_landing::a_second_identical_outside_landing_failure_starts_a_diagnosis
cargo test -q -p mason-daemon --lib -- diagcause::tests::an_outside_card_that_files_a_ticket_and_retries_does_not_hold_the_retry
echo "s2278 passed"
