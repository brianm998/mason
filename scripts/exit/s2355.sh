#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2355: the floating gear is gone from the iOS app and the iOS Settings screen exists.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)/clients/swift"
app=ios/MasonIOS/MasonIOSApp.swift
if grep -q 'gearshape\|Daemon settings\|PairedDaemonSettingsView' "$app"; then echo "FAIL: gear overlay still in $app"; exit 1; fi
grep -q 'IOSSettingsScreen' "$app" || { echo "FAIL: $app does not use IOSSettingsScreen"; exit 1; }
grep -q 'struct IOSSettingsScreen' Sources/MonitorUI/IOSSettings.swift || { echo "FAIL: IOSSettingsScreen missing"; exit 1; }
grep -q 'enum ConnectionPill' Sources/MonitorCore/Remote.swift || { echo "FAIL: ConnectionPill missing"; exit 1; }
echo "ok"
