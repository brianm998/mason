#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2215 exit test: the task graph card's text column never overlaps its bar block, in both monitor clients.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2215.md
grep -q 'testCardTextColumnEndsAboveTheBarBlock' clients/swift/Tests/MonitorCoreTests/TaskGraphGeometryTests.swift
grep -q 'testNoTwoTextFramesOfACardIntersect' clients/swift/Tests/MonitorUITests/GraphCardBarTests.swift
grep -q 'cardTextColumnEndsAboveTheBarBlock' clients/compose/core/src/test/kotlin/mason/monitor/TaskGraphGeometryTest.kt

if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  out=$(swift test --package-path clients/swift --filter 'testCardTextColumnEndsAboveTheBarBlock|testNoTwoTextFramesOfACardIntersect' 2>&1) || { echo "$out"; exit 1; }
  echo "$out"
  echo "$out" | grep -q 'testCardTextColumnEndsAboveTheBarBlock.*passed'
  echo "$out" | grep -q 'testNoTwoTextFramesOfACardIntersect.*passed'
fi
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && gradle --no-daemon -q :core:test --tests 'mason.monitor.TaskGraphGeometryTest.cardTextColumnEndsAboveTheBarBlock')
  grep -q 'cardTextColumnEndsAboveTheBarBlock' clients/compose/core/build/test-results/test/TEST-mason.monitor.TaskGraphGeometryTest.xml
fi
echo "OK s2215"
