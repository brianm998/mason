#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2188 exit test: the task graph's hover panel exists and its tests pass.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'func graphHoverPanel' clients/swift/Sources/MonitorUI/GraphHoverPanelView.swift
grep -q 'graphHoverPanel(node:' clients/swift/Sources/MonitorUI/TaskCard.swift
grep -q 'needsNothing' clients/swift/Sources/MonitorCore/GraphHoverPanel.swift
if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  swift test --package-path clients/swift --filter 'GraphHoverPanel'
fi
