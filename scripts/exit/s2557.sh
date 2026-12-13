#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2557 exit test: every command the Swift monitor sends records a pending command (task #2580).
set -euo pipefail
cd "$(dirname "$0")/.."/..
grep -q 'func describeNamed' clients/swift/Sources/MonitorCore/PendingCommands.swift
grep -q 'feature.control-pending' clients/features.toml
grep -q 'pendingLabel(kind: "provider"' clients/swift/Sources/MonitorUI/ProvidersPage.swift
# macOS only; the enumeration test fails when a command-sending method has no pending state.
if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  swift test --package-path clients/swift --filter 'PendingControlsTests|PendingControlsSnapshotTests'
fi
