#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1734: both exit-scripts suites declare `selects = "change"`, and record_proof honours it.
set -eu
cd "$(dirname "$0")/../.."
n=$(grep -c '^selects = "change"' .mason/mason.toml)
[ "$n" -eq 2 ] || { echo "FAIL: expected 2 selects lines, found $n"; exit 1; }
grep -q 'suite.selects_by_change && who.task.is_some()' crates/daemon/src/suites.rs \
  || { echo "FAIL: record_proof ignores selects_by_change"; exit 1; }
echo "PASS s1734"
