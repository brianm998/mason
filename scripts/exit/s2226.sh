#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2226 exit test (task #2180): the Swift monitor shows each account's serving tasks on its card,
# and the account on task rows (only with two or more accounts) and task pages.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2226.md
grep -q 'ForEach(card.serving)' clients/swift/Sources/MonitorUI/ProvidersPage.swift
grep -q 'a.account == b.account' clients/swift/Sources/MonitorUI/Sidebar.swift
grep -q 'Account: ' clients/swift/Sources/MonitorUI/Pages.swift

if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  out=$(swift test --package-path clients/swift --filter 'ProvidersTests|ProvidersSnapshotTests' 2>&1) || { echo "$out"; exit 1; }
  echo "$out"
  for t in testCardServingLines testRowAccountLabelRule testServingLinesDrawOnTheCard testRowAccountLabelDraws; do
    echo "$out" | grep -q "$t.*passed" || { echo "swift $t missing from the run"; exit 1; }
  done
fi
echo "OK s2226"
