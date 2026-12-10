#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2293 exit test (task #2261): the Swift top bar puts "LLM providers:" on its own line over the
# provider cards, like the Compose bar, and the offscreen width test passes.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2293.md
swift_src=clients/swift/Sources/MonitorUI/TopBar.swift
# The label and the cards share one leading-aligned VStack; no HStack puts the label beside them.
view=$(awk '/^struct TopBarProviders: View/,/^}/' "$swift_src")
echo "$view" | grep -q 'VStack(alignment: .leading, spacing: 2)'
echo "$view" | grep -q 'TopBarProvidersLabel(model: model)'
grep -q 'accessibilityIdentifier("topbar-providers")' "$swift_src"
# Compose already has the label over the cards.
grep -q 'Column(modifier, verticalArrangement = Arrangement.spacedBy(2.dp))' clients/compose/app/src/main/kotlin/mason/monitor/ui/TopBar.kt

if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  out=$(swift test --package-path clients/swift --filter 'TopBarFitTests' 2>&1) || { echo "$out"; exit 1; }
  echo "$out" | grep -E 's2293 |Test Case.*(passed|failed)' || true
  for t in testRenderTheProviderCardsOffscreen testCrowdedTopBarFitsTheMainWindowMinimum testMeasureTheProvidersGroupAgainstTheBar; do
    echo "$out" | grep -q "$t.*passed" || { echo "swift $t missing from the run"; exit 1; }
  done
fi
echo "OK s2293"
