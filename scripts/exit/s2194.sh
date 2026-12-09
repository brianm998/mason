#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2194 exit test: task graph card size and orientation (#2145).
# Needs macOS and Swift for the tests; skipped elsewhere, and when MASON_SKIP_SWIFT is set.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q '^Summary: ' docs/stages/s2194.md
grep -q 'rectangle.portrait.rotate' clients/swift/Sources/MonitorUI/TaskGraphPage.swift
if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "s2194: swift tests skipped: needs macOS and Swift"; exit 0
fi
log=$(mktemp /tmp/mason-s2194.XXXXXX)
trap 'rm -f "$log"' EXIT
if ! (cd clients/swift && swift test --filter 'TaskGraphScaleTests|TaskGraphScaleSnapshotTests|TaskGraphGeometryTests|TaskGraphSnapshotTests' >"$log" 2>&1); then
  tail -30 "$log" >&2; echo "FAIL: swift test exited non-zero" >&2; exit 1
fi
echo "OK s2194"
