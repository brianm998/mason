#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1761 exit test: every Skip testing control in the three monitors reads the pending label (task 1971).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1761.md

# Each client's view code that calls skipTest( must also read the pending label and isBusy.
for f in clients/swift/Sources/MonitorUI/Pages.swift \
         clients/compose/app/src/main/kotlin/mason/monitor/ui/Pages.kt \
         clients/compose/android/src/main/kotlin/mason/android/ui/PhoneScreens.kt; do
  grep -q 'skipTest(' "$f"
  grep -q 'skip_test' "$f"
  grep -Eq 'pendingLabel|PendingPill' "$f"
  grep -Eq 'isBusy|PendingPill' "$f"
  grep -q 'skipAllLabel' "$f"
  grep -q 'anySkipPending' "$f"
done
# The row-action menus go through the pending label too.
grep -q 'pendingCommand(task: row.id, action: a)' clients/swift/Sources/MonitorUI/Components.swift
grep -q 'PendingPill(model, row.id, a' clients/compose/app/src/main/kotlin/mason/monitor/ui/Components.kt
echo "OK s1761"
