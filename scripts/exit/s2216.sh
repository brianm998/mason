#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2216 exit test (task #2174): the zone-heading layout tests exist and pass in both clients, and
# the clients no longer cut a heading to one line.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2216.md
grep -q 'testVerticalHeadingsHoldTheStackedHeadingAtEveryScaleAndZoom' clients/swift/Tests/MonitorCoreTests/TaskGraphGeometryTests.swift
grep -q 'testZoneHeadingsStackTheIconAboveTheFullTitle' clients/swift/Tests/MonitorUITests/TaskGraphSnapshotTests.swift
grep -q 'verticalHeadingsHoldTheStackedHeadingAtEveryScaleAndZoom' clients/compose/core/src/test/kotlin/mason/monitor/TaskGraphGeometryTest.kt
grep -q 'zoneHeadingsKeepTheFullTitleBelowTheIcon' clients/compose/app/src/test/kotlin/mason/monitor/ui/TaskGraphPageTest.kt
if grep -q 'inRow' clients/swift/Sources/MonitorUI/TaskGraphPage.swift; then echo "inRow is back"; exit 1; fi
# The ZoneHeading views carry no one-line limit.
for f in clients/swift/Sources/MonitorUI/TaskGraphPage.swift clients/compose/app/src/main/kotlin/mason/monitor/ui/TaskGraphPage.kt; do
  body=$(awk '/struct ZoneHeading|fun ZoneHeading/{p=1} p{print} p&&/^}/{exit}' "$f")
  if echo "$body" | grep -Eq 'lineLimit\(1\)|maxLines = 1'; then echo "$f: heading still one line"; exit 1; fi
done

if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  out=$(swift test --package-path clients/swift --filter 'testVerticalHeadingsHoldTheStackedHeadingAtEveryScaleAndZoom|testZoneHeadingsStackTheIconAboveTheFullTitle' 2>&1) || { echo "$out"; exit 1; }
  echo "$out"
  echo "$out" | grep -q 'testVerticalHeadingsHoldTheStackedHeadingAtEveryScaleAndZoom.*passed' || { echo "swift geometry heading test missing from the run"; exit 1; }
  echo "$out" | grep -q 'testZoneHeadingsStackTheIconAboveTheFullTitle.*passed' || { echo "swift heading layout test missing from the run"; exit 1; }
fi
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && gradle --no-daemon -q :core:test --tests 'mason.monitor.TaskGraphGeometryTest.verticalHeadingsHoldTheStackedHeadingAtEveryScaleAndZoom' :app:test --tests 'mason.monitor.ui.TaskGraphPageTest.zoneHeadingsKeepTheFullTitleBelowTheIcon')
  grep -q 'verticalHeadingsHoldTheStackedHeadingAtEveryScaleAndZoom' clients/compose/core/build/test-results/test/TEST-mason.monitor.TaskGraphGeometryTest.xml || { echo "compose geometry heading test missing from the run"; exit 1; }
  grep -q 'zoneHeadingsKeepTheFullTitleBelowTheIcon' clients/compose/app/build/test-results/testDebugUnitTest/TEST-mason.monitor.ui.TaskGraphPageTest.xml 2>/dev/null \
    || grep -rq 'zoneHeadingsKeepTheFullTitleBelowTheIcon' clients/compose/app/build/test-results/ || { echo "compose heading layout test missing from the run"; exit 1; }
fi
echo "OK s2216"
