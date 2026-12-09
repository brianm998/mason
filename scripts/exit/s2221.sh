#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2221 exit test (task #2175): the zone-heading double-click tests exist in both clients and pass.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2221.md
grep -q 'testHeadingDoubleClickLeadsWhereTheTileDoubleClickLeads' clients/swift/Tests/MonitorUITests/ZoneHeadingDoubleClickTests.swift
grep -q 'zoneHeadingDoubleClickLeadsWhereTheTileDoubleClickLeads' clients/compose/app/src/test/kotlin/mason/monitor/ui/TaskGraphPageTest.kt
grep -q 'tileDoubleClicked(state: state)' clients/swift/Sources/MonitorUI/Components.swift
grep -q 'model.tileDoubleClicked(state)' clients/compose/app/src/main/kotlin/mason/monitor/ui/TaskGraphPage.kt

if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  out=$(swift test --package-path clients/swift --filter 'ZoneHeadingDoubleClickTests' 2>&1) || { echo "$out"; exit 1; }
  echo "$out"
  for t in testHeadingDoubleClickLeadsWhereTheTileDoubleClickLeads testHeadingDoubleClickCases testSingleClickOnAHeadingChangesNothing; do
    echo "$out" | grep -q "$t.*passed" || { echo "swift $t missing from the run"; exit 1; }
  done
fi
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && gradle --no-daemon -q :app:test --tests 'mason.monitor.ui.TaskGraphPageTest')
  grep -rq 'zoneHeadingDoubleClickLeadsWhereTheTileDoubleClickLeads' clients/compose/app/build/test-results/ || { echo "compose heading double-click test missing from the run"; exit 1; }
fi
echo "OK s2221"
