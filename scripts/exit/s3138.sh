#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s3138 exit test: the Android phone graph draws the board's groups and features.toml marks android done (a cargo test cannot read Kotlin or the client table).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q 'groups' clients/compose/android/src/main/kotlin/mason/android/ui/PhoneGraph.kt
grep -q 'graph_layout\|pickGraphLayout' clients/compose/android/src/main/kotlin/mason/android/ui/PhoneGraph.kt
python3 -I - <<'PY'
import re, sys
t = open("clients/features.toml").read()
m = re.search(r'^\[feature\.task-graph-board\]\n(.*?)(?=^\[|\Z)', t, re.S | re.M)
if not m or not re.search(r'^android = "done"$', m.group(1), re.M):
    sys.exit("task-graph-board android is not done")
PY
echo "OK s3138"
