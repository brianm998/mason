#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2407 exit test: the six plain daemon test files live in the `it` executable (decision 2182),
# and no exit script still names one of them as a test target of its own.
set -euo pipefail
cd "$(dirname "$0")/../.."
for m in base_red_group circling disk_history fetch_deadline landing_new_tests landing_skip; do
  [ ! -e "crates/daemon/tests/$m.rs" ] || { echo "FAIL: $m.rs is still a top-level target"; exit 1; }
  [ -e "crates/daemon/tests/it/$m.rs" ] || { echo "FAIL: it/$m.rs is missing"; exit 1; }
  grep -qx "mod $m;" crates/daemon/tests/it/main.rs || { echo "FAIL: it/main.rs lacks mod $m"; exit 1; }
  if grep -rn -- "--test $m\b" scripts .github .mason 2>/dev/null; then echo "FAIL: a script runs $m as its own target"; exit 1; fi
done
n=$(ls crates/daemon/tests/*.rs | wc -l | tr -d ' ')
# lib, bin and `it` are three more executables; s475 holds the total to 24.
[ $((n + 3)) -le 24 ] || { echo "FAIL: $n top-level daemon test files"; exit 1; }
grep -q "decision 1656" scripts/exit/s665.sh
echo "s2407 OK"
