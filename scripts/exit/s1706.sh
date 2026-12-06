#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1706 exit test: s1015 passes and no longer mentions unit_modules.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
out=$(bash scripts/exit/s1015.sh)
[ "$out" = "s1015 passed" ]
if grep -q unit_modules scripts/exit/s1015.sh; then echo "stale unit_modules check"; exit 1; fi
echo "s1706 passed"
