#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2394 exit test: Home's graph section on the Compose desktop monitor is the mini task graph.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
pages=clients/compose/app/src/main/kotlin/mason/monitor/ui/Pages.kt
page=clients/compose/app/src/main/kotlin/mason/monitor/ui/TaskGraphPage.kt
if grep -q 'TaskGraphStripView' "$pages" "$page"; then echo "FAIL: TaskGraphStripView is still used" >&2; exit 1; fi
grep -q 'MiniTaskGraph(model)' "$pages" || { echo "FAIL: Pages.kt does not use MiniTaskGraph" >&2; exit 1; }
body=$(sed -n '/internal fun MiniTaskGraph/,/^}/p' "$page")
echo "$body" | grep -q 'TaskGraphCanvas(' || { echo "FAIL: mini graph lacks TaskGraphCanvas" >&2; exit 1; }
echo "$body" | grep -q 'TaskCardSize.XS' || { echo "FAIL: mini graph is not TaskCardSize.XS" >&2; exit 1; }
echo "s2394 OK"
