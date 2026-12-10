#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2279 exit test: a landed flaky-test fix leaves the quarantine on probation (decision 2054).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2279.md
grep -q 'fn a_landed_fix_puts_the_quarantine_on_probation' crates/daemon/tests/it/flaky_probation.rs
grep -q 'fn flakes_before_a_landed_fix_do_not_count' crates/daemon/src/autoquarantine.rs
cargo test -q -p mason-daemon --bin masond -- autoquarantine::
cargo test -q -p mason-daemon --test it -- flaky_probation::
echo "OK s2279"
