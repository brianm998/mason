#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1483 exit test (#1479): s759 compares the runner's output exactly, without its MASON-EXIT-TIME lines.
set -euo pipefail
cd "$(dirname "$0")/../.."
# The exact comparison first drops the runner's timing lines (and its own "exit-scripts: " notes).
grep -qF "grep -v '^MASON-EXIT-TIME ' | grep -v '^exit-scripts: ')\" = \"PASS s001\" ]" scripts/exit/s759.sh
bash scripts/exit/s759.sh
echo "s1483 OK"
