#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2367: the phone routes Landing, Landed, Health and Settings with compact, and the compact
# branches have no sideways scroll.
set -euo pipefail
cd "$(dirname "$0")/../.."
S=clients/swift/Sources/MonitorUI
for p in 'LandingPage(model: model, compact: true)' 'LandedPage(model: model, compact: true)' \
    'LandingBatchPage(model: model, id: id, compact: true)' 'LandingHistoryPage(model: model, project: p, compact: true)' \
    'LandingDebtsPage(model: model, project: p, compact: true)' 'HealthPage(model: model, compact: true)' \
    'SettingsPage(model: model, compact: true)'; do
  grep -qF "$p" $S/PhoneScreens.swift
done
grep -qF 'LandingPage(model: model, compact: true, scrolls: false)' $S/PhoneTabs.swift
grep -qF 'LandedPage(model: model, compact: true, scrolls: false)' $S/PhoneTabs.swift
# The compact branch of the Landing and Landed pages is a plain VStack; the one sideways scroll is the Mac branch.
[ "$(grep -c 'ScrollView(.horizontal)' $S/LandedPage.swift)" -eq 1 ]
awk '/if compact \{/{f=1} /\} else \{/{f=0} f && /ScrollView\(.horizontal\)/{bad=1} END{exit bad}' $S/Pages.swift
grep -q 'TaskGraphPinch' clients/swift/Sources/MonitorCore/TaskGraphSettings.swift
echo "s2367 ok"
