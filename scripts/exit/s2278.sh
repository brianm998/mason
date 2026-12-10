#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2278 exit test: a first outside landing failure starts no diagnosis and is retried; the
# `it` module that proves it exists with both tests, and runs.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
f=crates/daemon/tests/it/landing_outside_retry.rs
grep -q '^mod landing_outside_retry;' crates/daemon/tests/it/main.rs
grep -q 'fn a_first_outside_landing_failure_is_retried_with_no_diagnosis' "$f"
grep -q 'fn a_second_identical_outside_landing_failure_starts_a_diagnosis' "$f"
out=$(cargo test -p mason-daemon --test it landing_outside_retry 2>&1) || { echo "$out" | tail -30 >&2; exit 1; }
echo "$out" | grep -q 'test result: ok. 2 passed' || { echo "FAIL: expected 2 tests to run" >&2; exit 1; }
echo "s2278: all checks passed"
