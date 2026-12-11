#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2315 exit test: the Compose monitors keep a task-graph edge's kind and draw a file hold dashed
# (decision 2090). Source markers only; the Kotlin test runs in the compose-clients suite.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2315.md
grep -q 'val kind: String' clients/compose/core/src/main/kotlin/mason/monitor/TaskGraphGeometry.kt
grep -q 'dashPathEffect' clients/compose/app/src/main/kotlin/mason/monitor/ui/TaskGraphPage.kt
grep -q 'dashPathEffect' clients/compose/android/src/main/kotlin/mason/android/ui/PhoneGraph.kt
grep -q 'holdEdgeKeepsItsKind' clients/compose/core/src/test/kotlin/mason/monitor/TaskGraphGeometryTest.kt
echo "OK s2315"
