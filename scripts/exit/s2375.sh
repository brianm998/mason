#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2375 exit test: the owner-action card tests exist and the code they test is wired in. The
# swift-clients suite runs the tests themselves; this fails if one is missing.
set -euo pipefail
cd "$(dirname "$0")/../.."

core=clients/swift/Tests/MonitorCoreTests/OwnerActionTests.swift
ui=clients/swift/Tests/MonitorUITests/OwnerActionCardTests.swift
for t in testInlineRunsSplitCodeSpans testRowsCarryAllFourBlockKinds testDoneOnlyWhenNotDoneAndUndoOnlyWithCanUntick \
         testCardCollapsedOnlyWhenDoneAndNotExpanded testClosingText testTaskSectionShowsSummaryForOwnerActionTask; do
    grep -q "func $t()" "$core" || { echo "missing core test $t"; exit 1; }
done
for t in testCardsDrawTextCommandEditAndContentBlocks testCopyGoesThroughTheModelCopier; do
    grep -q "func $t()" "$ui" || { echo "missing render test $t"; exit 1; }
done
grep -q 'owner-action:card:' clients/swift/Sources/MonitorUI/OwnerActionChecklist.swift
grep -q 'struct CodeBox' clients/swift/Sources/MonitorUI/Components.swift
grep -q 'CodeBox(' clients/swift/Sources/MonitorUI/ChatView.swift
grep -q 'CodeBox(' clients/swift/Sources/MonitorUI/InstructionsDialog.swift
grep -q 'OwnerAction.taskText' clients/swift/Sources/MonitorUI/Pages.swift
grep -q '^\[feature.owner-action-cards\]' clients/features.toml
echo "s2375 ok"
