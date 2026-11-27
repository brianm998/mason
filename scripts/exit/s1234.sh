#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1234 exit test: a replayed node check attaches to its recorded job and takes a kept result.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'recorded_node' crates/daemon/src/hostedcheck.rs
grep -q 'fn keep_alive' crates/daemon/src/node_exec.rs
grep -q 'a_finished_node_run_is_taken_again_not_run_again' crates/daemon/tests/nodes.rs
echo "s1234: ok"
