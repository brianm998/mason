#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1550 exit test (#1526): with a fake account whose readings climb fast, a queued task is held
# with the reason shown, and starts after the window resets; pacing sits only in admission, so a
# running step is never stopped by it; the parked-context cap and the warm-first resume batches
# hold in the pure tests.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q 'pacing_hold_cached' crates/daemon/src/daemon.rs
grep -q 'pace_resume' crates/daemon/src/jobs.rs
grep -q 'pace_resume' crates/daemon/src/ownwait.rs
# Pacing must not appear on any path that stops a running step.
! grep -n 'pacing_hold\|pace_hold' crates/daemon/src/jobs.rs crates/daemon/src/ownwait.rs
cargo test -p mason-daemon --lib pacing::tests:: -- --quiet
cargo test -p mason-daemon --test it pacing:: -- --quiet
echo "s1550 passed"
