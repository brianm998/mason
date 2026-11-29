#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1355 exit test: a task other queued tasks wait on ranks as if it started 30 minutes earlier.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q 'pub fn ranked_start' crates/daemon/src/blockers.rs
grep -q 'unblock_credit_s' crates/daemon/src/sched.rs
grep -q 'crate::blockers::ranked_start' crates/daemon/src/daemon.rs
cargo test -p mason-daemon --lib blockers::credit_tests:: -- --quiet
echo "s1355 passed"
