#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2161 exit test: the Swift monitor draws the task graph page and the home strip.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2161.md
grep -q 'case graph' clients/swift/Sources/MonitorCore/Navigation.swift
grep -q 'TaskGraphGeometry' clients/swift/Sources/MonitorCore/TaskGraphGeometry.swift
grep -q '^\[feature.task-graph-home-strip\]' clients/features.toml
# The Swift package's test bundles do not all build on Linux, so run it on macOS only.
if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  swift test --package-path clients/swift --filter 'TaskGraphGeometryTests|TaskGraphSnapshotTests|FollowOnlyWhatTheyShowTests'
fi
echo "OK s2161"
