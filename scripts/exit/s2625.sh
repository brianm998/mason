#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2625 exit test: the stale run-ref sweep deletes finished and record-less old refs and
# reports, never deletes, foreign branches. The test itself runs in the daemon `it` binary;
# this checks the pieces are in place.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'pub fn sweep_remote' crates/daemon/src/remote.rs
grep -q 'pub fn run_ref_records' crates/daemon/src/remote.rs
grep -q 'data_dir.join("checks")' crates/daemon/src/remote.rs
grep -q 'mod run_ref_sweep;' crates/daemon/tests/it/main.rs
test -f crates/daemon/tests/it/run_ref_sweep.rs
echo "OK s2625"
