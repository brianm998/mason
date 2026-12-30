#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s2766: the sidebar toggle exists in both desktop monitors.
set -euo pipefail
cd "$(dirname "$0")/../.."
awk '/^\[feature.sidebar-toggle\]/{f=1;next} /^\[/{f=0} f' clients/features.toml > /tmp/s2766.$$
grep -q '^swift = "done"' /tmp/s2766.$$ && grep -q '^compose = "done"' /tmp/s2766.$$ || { rm -f /tmp/s2766.$$; echo "FAIL feature table"; exit 1; }
rm -f /tmp/s2766.$$
# Decision 2832 moved the button from the top bar to its panel, and over the main view while hidden.
sw=clients/swift/Sources/MonitorUI
kt=clients/compose/app/src/main/kotlin/mason/monitor/ui
grep -q 'accessibilityIdentifier("sidebar-toggle")' $sw/Sidebar.swift
grep -q 'SidebarToggleButton(model: model)' $sw/Sidebar.swift
grep -q 'SidebarToggleButton(model: model)' $sw/Pages.swift
grep -q 'testTag("sidebar-toggle")' $kt/TopBar.kt
grep -q 'SidebarToggle(model)' $kt/Sidebar.kt
grep -q 'SidebarToggle(model)' $kt/Pages.kt
grep -q '"sidebarHidden"' clients/swift/Sources/MonitorCore/Model.swift
grep -q '"sidebarHidden"' clients/compose/core/src/main/kotlin/mason/monitor/Model.kt
if [ -n "${MASON_SKIP_SWIFT:-}" ]; then
  echo "skip: MASON_SKIP_SWIFT"
elif command -v swift >/dev/null 2>&1 && [ "$(uname)" = Darwin ]; then
  (cd clients/swift && swift test --filter SidebarToggle >/dev/null 2>&1) || { echo "FAIL swift SidebarToggle"; exit 1; }
else
  echo "skip: no swift toolchain"
fi
if [ -n "${MASON_SKIP_COMPOSE:-}" ]; then
  echo "skip: MASON_SKIP_COMPOSE"
elif [ -x clients/compose/gradlew ] && command -v java >/dev/null 2>&1; then
  (cd clients/compose && ./gradlew --offline -q :core:test --tests '*SidebarToggleTest' >/dev/null 2>&1) || { echo "FAIL compose SidebarToggleTest"; exit 1; }
else
  echo "skip: no gradle toolchain"
fi
echo "OK s2766"
