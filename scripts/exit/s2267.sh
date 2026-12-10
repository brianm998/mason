#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2267 exit test (task #2218): the sidebar's task rows are task cards; the MonitorCore tests pass.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2267.md
grep -q 'testAFullRowKeepsEveryPieceOnTheCard' clients/swift/Tests/MonitorCoreTests/SidebarCardContentTests.swift
grep -q 'sidebar-task-cards' clients/features.toml
grep -q 'SidebarCardLook' clients/swift/Sources/MonitorUI/Sidebar.swift

if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  out=$(swift test --package-path clients/swift --filter 'SidebarCardContentTests' 2>&1) || { echo "$out"; exit 1; }
  echo "$out"
  echo "$out" | grep -q 'testAFullRowKeepsEveryPieceOnTheCard.*passed' || { echo "content test missing from the run"; exit 1; }
fi
echo "OK s2267"
