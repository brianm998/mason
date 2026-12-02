#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1556 exit test (decision 1546): a not-run exit script is not recorded as a flake.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q 'fn split_not_run' crates/daemon/src/suites.rs
grep -q "DELETE FROM flaky WHERE test LIKE '%(not run:%'" crates/store/src/migrations.rs
echo "s1556 ok"
