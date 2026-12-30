#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s2763 exit test: with every step passed or skipped, the New Project Setup label does not say "for you".
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'fun stepsLabel' clients/compose/core/src/main/kotlin/mason/monitor/NewProject.kt
grep -q 'func stepsLabel' clients/swift/Sources/MonitorCore/NewProject.swift
if grep -rn 'NewProjectWords.steps(' clients/swift/Sources/MonitorUI clients/compose/app/src/main; then
  echo "s2763 FAIL: a window still counts every step" >&2
  exit 1
fi
if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  swift test --package-path clients/swift --filter 'NewProjectTests/testSetupLabelCountsOpenSteps'
fi
if [ -x clients/compose/gradlew ] && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && ./gradlew --offline -q :core:test --tests 'mason.monitor.NewProjectTest')
fi
echo "OK s2763"
