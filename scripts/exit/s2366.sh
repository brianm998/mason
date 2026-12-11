#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2366: the iPad's ⌘F shortcut, the releaseActions gate and the task card's context menu exist.
set -euo pipefail
cd "$(dirname "$0")/../.."
S=clients/swift/Sources
grep -q 'keyboardShortcut("f", modifiers: .command)' $S/MonitorUI/PadRoot.swift
grep -q 'releaseActions' $S/MonitorCore/PlatformFeatures.swift
grep -q 'releasesReadOnly' $S/MonitorUI/ReleasesPage.swift
grep -q 'contextMenu' $S/MonitorUI/TaskCard.swift
grep -q 'contextMenu' $S/MonitorUI/Sidebar.swift
echo "s2366 ok"
