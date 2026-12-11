#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2320 exit test (#2287): the cargo-test guard lives in s2124.sh, s06.sh has none, and s2124 is weighted heavy.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
! grep -q 'cargo test' scripts/exit/s06.sh
grep -qF '[ -n "${MASON_TESTS_ALREADY_RAN:-}" ] || cargo test' scripts/exit/s2124.sh
awk '$1=="s2124" && $2>=900 {f=1} END {exit !f}' scripts/exit/weights.txt
grep -qF 'scripts/exit/s2124.sh' scripts/exit/s1261.sh
echo "s2320 OK"
