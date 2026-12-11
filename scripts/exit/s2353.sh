#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2353 exit test: every Directory under LocalAppDataFolder in mason.wxs has a RemoveFolder (ICE64).
set -euo pipefail
cd "$(dirname "$0")/../.."
python3 -I scripts/tests/wxs_components.py
bad=$(mktemp)
grep -v 'Id="RemoveProgramsDir"' packaging/windows/mason.wxs > "$bad"
if python3 -I scripts/tests/wxs_components.py "$bad" >/dev/null; then echo "missing RemoveFolder not caught"; exit 1; fi
rm -f "$bad"
echo "s2353 passed"
