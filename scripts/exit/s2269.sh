#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2269 exit test (task #2220): Landing task cards, sized from the project card's width.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2269.md
grep -q 'feature.landing-task-cards' clients/features.toml
grep -q 'testTaskCardSizeChangesAtEachThreshold' clients/swift/Tests/MonitorCoreTests/LandingTaskCardsTests.swift

if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  out=$(swift test --package-path clients/swift --filter 'LandingTaskCardsTests' 2>&1) || { echo "$out"; exit 1; }
  echo "$out"
  echo "$out" | grep -q 'testTaskCardSizeChangesAtEachThreshold.*passed' || { echo "threshold test missing from the run"; exit 1; }
fi
echo "OK s2269"
