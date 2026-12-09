#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2214 exit test: the pace hold ignores one whole-percent step right after a reset.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2214.md
grep -q 'MIN_SPAN_SECS' crates/daemon/src/pacing.rs
cargo test -p mason-daemon pacing:: 2>&1 | tee /tmp/s2214.out | tail -5
grep -q 'one_whole_percent_step_does_not_hold ... ok' /tmp/s2214.out
echo "OK s2214"
