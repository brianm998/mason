#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2247 exit test (#2213): task graph card fit: fixed gaps, padding, project after the key, two-way scroll.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q '^Summary: ' docs/stages/s2247.md
grep -q 'feature.task-graph-card-fit' clients/features.toml
grep -q 'ScrollView(\[.horizontal, .vertical\])' clients/swift/Sources/MonitorUI/TaskGraphPage.swift
! grep -q 'showProject' clients/swift/Sources/MonitorUI/TaskGraphPage.swift
test -s clients/swift/Tests/MonitorCoreTests/TaskGraphCardFitTests.swift
if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "== (Swift tests skipped: needs macOS and Swift)"
else
  log=$(mktemp /tmp/mason-s2247.XXXXXX); trap 'rm -f "$log"' EXIT
  (cd clients/swift && swift test --filter 'TaskGraphCardFitTests|TaskGraphScaleTests|TaskGraphGeometryTests|TaskGraphCardFitRenderTests' >"$log" 2>&1) || { tail -30 "$log" >&2; echo "FAIL: swift test" >&2; exit 1; }
fi
