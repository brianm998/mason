#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2369: the phone has a chat entry, and OwnerSessionSheet is attached outside TopBar's own body.
set -euo pipefail
cd "$(dirname "$0")/../.."
S=clients/swift/Sources
grep -q 'more:chats' $S/MonitorUI/PhoneTabs.swift
grep -q 'phone-chats' $S/MonitorUI/PhoneTabs.swift
grep -q 'PhoneChatsScreen' $S/MonitorUI/PhoneChats.swift
grep -q 'OwnerSessionSheet' $S/MonitorUI/SessionSheets.swift
grep -q 'sessionSheets' $S/MonitorUI/TopBar.swift
! grep -q 'OwnerSessionSheet' $S/MonitorUI/TopBar.swift
grep -q 'ChatSheetFit' $S/MonitorUI/Sidebar.swift
echo "s2369 ok"
