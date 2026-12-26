#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Monitor top bar (s1674, task 1679): the mascot keeps 48..96 pt, usage is a card per account, the
# tiles wrap into two rows before any text truncates. The layout tests run in the clients' own
# suites (swift test, gradle test); this script checks that both clients carry the rules.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
fail() { echo "FAILED: $*" >&2; exit 1; }
sw=clients/swift/Sources/MonitorUI/TopBar.swift
kt=clients/compose/app/src/main/kotlin/mason/monitor/ui/TopBar.kt
echo "== 1. the mascot's limits"
grep -q 'topBarMascotMinSide: CGFloat = 48' "$sw" || fail "Swift has no 48 pt minimum"
grep -q 'TOP_BAR_MASCOT_MIN: Dp = 48.dp' "$kt" || fail "Compose has no 48 dp minimum"
grep -q 'min(illustration, bar)' "$sw" || fail "Swift maximum is not the full illustration"
grep -q 'minOf(illustration, bar)' "$kt" || fail "Compose maximum is not the full illustration"
echo "== 2. usage: one card per account (decision 2010 replaced the split usage text)"
grep -q 'TopBarProviders(model: model)' "$sw" || fail "Swift draws no provider cards"
grep -q 'ForEach(chips)' "$sw" || fail "Swift does not draw one card per account"
grep -q 'fun TopBarProviders(cards: List<TopBarProvider>' "$kt" || fail "Compose draws no provider cards"
grep -q 'TopBarProvider.cards(' "$kt" || fail "Compose does not draw one card per account"
grep -q 'topBarUsageSplit' "$sw" "$kt" && fail "the usage text split is back beside the cards"
echo "== 3. the order of giving way: two forms of tiles, then truncation"
grep -q 'ViewThatFits' "$sw" || fail "Swift has no fit choice"
grep -q 'SubcomposeLayout' "$kt" || fail "Compose has no measured fit choice"
echo "== 4. the tests are in place"
grep -q 'testMascotIsFullSizeWithRoomAndNeverUnder48' clients/swift/Tests/MonitorUITests/TopBarFitTests.swift || fail "Swift layout test missing"
grep -q 'theBarHasOneCardPerAccountOfTheUsageViewInPriorityOrder' clients/compose/app/src/test/kotlin/mason/monitor/ui/TopBarTest.kt || fail "Compose card test missing"
grep -q 'testProviderCardsAreTheAccountsInOrderWithTheirLevels' clients/swift/Tests/MonitorUITests/TopBarFitTests.swift || fail "Swift card test missing"
echo "s1674 exit test passed"
