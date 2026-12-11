#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2376 exit test: the Compose owner-action card tests exist and the code they test is wired in.
# The compose-clients suite runs the tests themselves; this fails if one is missing.
set -euo pipefail
cd "$(dirname "$0")/../.."

core=clients/compose/core/src/test/kotlin/mason/monitor/OwnerActionTest.kt
ui=clients/compose/app/src/test/kotlin/mason/monitor/ui/OwnerActionCardUiTest.kt
for t in inlineRunsSplitCodeSpans rowsCarryAllFourBlockKinds doneOnlyWhenNotDoneAndUndoOnlyWithCanUntick \
         cardCollapsedOnlyWhenDoneAndNotExpanded untickRequestAndResult closingTextDuringTheGrace \
         taskSectionShowsSummaryForOwnerActionTask; do
    grep -q "fun $t()" "$core" || { echo "missing core test $t"; exit 1; }
done
for t in cardsDrawAllFourBlockKindsWithACopyButtonPerBox copyButtonsPassTheBoxTextToTheCopier; do
    grep -q "fun $t()" "$ui" || { echo "missing UI test $t"; exit 1; }
done
app=clients/compose/app/src/main/kotlin/mason/monitor/ui
grep -q 'owner-action:card:' $app/OwnerActionChecklist.kt
grep -q 'fun CodeBox' $app/Components.kt
grep -q 'CodeBox(' $app/ChatView.kt
grep -q 'CodeBox(' $app/InstructionsDialog.kt
grep -q 'OwnerAction.taskText' $app/Pages.kt
grep -q '^\[feature.owner-action-cards\]' clients/features.toml
echo "s2376 ok"
