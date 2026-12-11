#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2368 exit test: the iPhone task page has its own pieces (decision entry and full-screen sheet,
# collapsible sections, bottom action bar, following log tail) and the Tasks tab rows have swipe
# actions. A static check; the Swift tests run in the swift-clients suite.
set -euo pipefail
cd "$(dirname "$0")/../.."
ui=clients/swift/Sources/MonitorUI
grep -q 'enum PhoneTaskPage' $ui/PhoneTaskPage.swift
grep -q 'struct PhoneDecisionEntry' $ui/PhoneTaskPage.swift
grep -q 'struct PhoneCollapsibleSection' $ui/PhoneTaskPage.swift
grep -q 'struct LogTailView' $ui/PhoneTaskPage.swift
grep -q 'presentationDetents' $ui/PhoneTaskPage.swift
grep -q 'asBottomBar' $ui/Components.swift
grep -q 'PhoneActions.isDestructive' $ui/Components.swift
grep -q '\.swipeActions' $ui/PhoneTabs.swift
grep -q 'PhoneSwipe.items' $ui/PhoneTabs.swift
grep -q 'enum PhoneActions' clients/swift/Sources/MonitorCore/PhoneTaskActions.swift
echo "OK s2368"
