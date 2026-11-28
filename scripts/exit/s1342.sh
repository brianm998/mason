#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1342 exit test: a repeated red (circling in a develop step, or the same failing set on two
# test-step reds) gets one fresh-eyes diagnosis whose note is shown once to the next round.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q 'pub fn on_test_red' crates/daemon/src/repeatred.rs
grep -q 'pub fn on_circling' crates/daemon/src/repeatred.rs
grep -q 'crate::repeatred::on_test_red' crates/daemon/src/jobs.rs
grep -q 'crate::repeatred::on_circling' crates/daemon/src/jobs.rs
grep -q 'diagnose_repeat_model' crates/daemon/src/config.rs
cargo test -p mason-daemon --lib repeatred::tests:: -- --quiet
echo "s1342 passed"
