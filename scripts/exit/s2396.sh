#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2396 exit test: release e2e uninstall/PATH checks (task 2364).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
python3 -I scripts/tests/release_workflow.py
f=.github/workflows/release.yml
! grep -q 'if dpkg -L' "$f"
grep -qF "dpkg-query -W -f='\${db:Status-Abbrev}'" "$f"
grep -q "TrimEnd('\\\\\\\\')" "$f" || grep -qF "TrimEnd('\\')" "$f"
grep -q 'user PATH entry' "$f"
echo "OK s2396"
