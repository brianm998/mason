#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s2227 exit test: the Compose client shows each account's serving tasks on its card, the account
# on task rows (only with more than one account) and an Account line on the task page; the core
# tests for those rules are green.
set -euo pipefail
cd "$(dirname "$0")/../.."
c=clients/compose
grep -q 'object ProviderServing' $c/core/src/main/kotlin/mason/monitor/Providers.kt
grep -q 'ServingList(model, card.name, status)' $c/app/src/main/kotlin/mason/monitor/ui/ProvidersPage.kt
# The sidebar row is a task card since decision 2057: its account comes through SidebarCard.pieces.
grep -q 'SidebarCard.pieces(row, model.accountCount' $c/app/src/main/kotlin/mason/monitor/ui/Sidebar.kt
grep -q 'account = ProviderServing.rowLabel(r, accounts)' $c/core/src/main/kotlin/mason/monitor/SidebarCard.kt
grep -q 'p.account?.let { Text(it' $c/app/src/main/kotlin/mason/monitor/ui/Sidebar.kt
grep -q 'ProviderServing.pageLine(r)' $c/app/src/main/kotlin/mason/monitor/ui/Pages.kt
grep -q 'ProviderServing.rowLabel(r, accounts)' $c/android/src/main/kotlin/mason/android/ui/PhoneScreens.kt
grep -q 'ProviderServing.pageLine(row)' $c/android/src/main/kotlin/mason/android/ui/PhoneScreens.kt
grep -q 'ProviderServing.lines(p, model.daemonNow())' $c/android/src/main/kotlin/mason/android/ui/PhoneScreens.kt
for t in servingLinesKeepTheDaemonsOrderAndMuteWaiting servingLinesLeaveOutWhatIsUnknown rowLabelOnlyWithMoreThanOneAccount taskPageAccountLine; do
  grep -q "fun $t" $c/core/src/test/kotlin/mason/monitor/ProvidersTest.kt
done
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd $c && gradle --no-daemon -q :core:test --tests 'mason.monitor.ProvidersTest')
fi
