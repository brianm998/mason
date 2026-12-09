#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2216 exit test (task #2174): the zone-heading layout tests exist in both clients, and the
# clients no longer cut a heading to one line.
set -euo pipefail
cd "$(dirname "$0")/../.."

need() { grep -q "$2" "$1" || { echo "missing in $1: $2"; exit 1; }; }
need clients/swift/Tests/MonitorCoreTests/TaskGraphGeometryTests.swift testVerticalHeadingsHoldTheStackedHeadingAtEveryScaleAndZoom
need clients/swift/Tests/MonitorUITests/TaskGraphSnapshotTests.swift testZoneHeadingsStackTheIconAboveTheFullTitle
need clients/compose/core/src/test/kotlin/mason/monitor/TaskGraphGeometryTest.kt verticalHeadingsHoldTheStackedHeadingAtEveryScaleAndZoom
need clients/compose/app/src/test/kotlin/mason/monitor/ui/TaskGraphPageTest.kt zoneHeadingsKeepTheFullTitleBelowTheIcon
! grep -q 'inRow' clients/swift/Sources/MonitorUI/TaskGraphPage.swift || { echo "inRow is back"; exit 1; }
# The ZoneHeading views carry no one-line limit.
for f in clients/swift/Sources/MonitorUI/TaskGraphPage.swift clients/compose/app/src/main/kotlin/mason/monitor/ui/TaskGraphPage.kt; do
  body=$(awk '/struct ZoneHeading|fun ZoneHeading/{p=1} p{print} p&&/^}/{exit}' "$f")
  ! echo "$body" | grep -Eq 'lineLimit\(1\)|maxLines = 1' || { echo "$f: heading still one line"; exit 1; }
done
echo "s2216 OK"
