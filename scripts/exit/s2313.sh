#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2313 exit test: the Swift monitor keeps a task-graph edge's kind and draws a file hold dashed
# (decision 2088). Runs the MonitorCore geometry test when swift is here; nothing is shown.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q 'public var kind: String' clients/swift/Sources/MonitorCore/TaskGraphGeometry.swift
grep -q 'dash: holdDash' clients/swift/Sources/MonitorUI/TaskGraphPage.swift
# The home strip that drew holds with stripHoldDash is gone (decision 2132: the mini task graph
# replaced it); the graph page picks a hold edge's stroke in TaskGraphEdges.style (#3762).
grep -q 'case GraphEdgeKind.hold: return StrokeStyle(lineWidth: 1.5, dash: holdDash)' clients/swift/Sources/MonitorUI/TaskGraphPage.swift
! grep -rq 'stripHoldDash' clients/swift/Sources
if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  swift test --package-path clients/swift --filter 'TaskGraphGeometryTests'
else
  echo "swift not run here" >&2
fi
echo "OK s2313"
