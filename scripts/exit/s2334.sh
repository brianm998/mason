#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2334 exit test: mason.wxs components have fixed GUIDs and HKCU registry keypaths (WiX CNDL0230).
set -euo pipefail
cd "$(dirname "$0")/../.."
python3 -I scripts/tests/wxs_components.py
bad=$(mktemp)
sed 's/Guid="[0-9A-F-]*" Win64/Guid="*" Win64/' packaging/windows/mason.wxs > "$bad"
if python3 -I scripts/tests/wxs_components.py "$bad" >/dev/null; then echo "star guid not caught"; exit 1; fi
rm -f "$bad"
echo "s2334 passed"
