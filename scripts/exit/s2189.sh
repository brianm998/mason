#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2189 exit test: the Compose task graph has the card size steps, the rotate switch and the hover panel,
# and their tests exist (the Gradle Compose test suite itself runs in the checks).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2189.md
c=clients/compose
grep -q 'val SCALES = listOf(0.75, 1.0, 1.25, 1.5, 2.0, 2.5, 3.0)' $c/core/src/main/kotlin/mason/monitor/TaskGraphGeometry.kt
grep -q 'verticalEdgesEndOnTheNeededCardsTopEdge' $c/core/src/test/kotlin/mason/monitor/TaskGraphGeometryTest.kt
for t in plusAndMinusResizeTheCardsAndStopAtTheEnds rotateMakesQueuedSitAboveDeveloping hoveringACardShowsThePanelAndANeedLinkOpensThatTask; do
  grep -q "$t" $c/app/src/test/kotlin/mason/monitor/ui/TaskGraphPageTest.kt
done
grep -q 'graph:rotate' $c/android/src/main/kotlin/mason/android/ui/PhoneGraph.kt
echo "OK s2189"
