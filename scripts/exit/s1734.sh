#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1734: record_proof honours a suite's `selects = "change"` (the definition lines follow once the
# running daemon knows the key).
set -eu
cd "$(dirname "$0")/../.."
grep -q 'suite.selects_by_change && who.task.is_some()' crates/daemon/src/suites.rs \
  || { echo "FAIL: record_proof ignores selects_by_change"; exit 1; }
echo "PASS s1734"
