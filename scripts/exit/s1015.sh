#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1015 exit test: the by-name-scan note is gone; the coverage note is still written.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
f=crates/daemon/src/affected.rs
if grep -q 'lib: {} of {} modules, by name scan' "$f"; then echo "unit note still present"; exit 1; fi
grep -q 'by the coverage map of' "$f"
grep -q 'fn a_change_inside_one_function_selects_exactly_the_tests_the_map_says_ran_it' "$f"
echo "s1015 passed"
