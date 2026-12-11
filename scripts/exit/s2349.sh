#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2349: the phone has its own platform features, set at the phone root, and the iOS app sets a copier.
set -euo pipefail
cd "$(dirname "$0")/../.."
c=clients/swift
grep -q 'static let phone' $c/Sources/MonitorCore/PlatformFeatures.swift
grep -q 'features, .phone' $c/Sources/MonitorUI/Phone.swift
grep -q 'model.copier' $c/ios/MasonIOS/MasonIOSApp.swift
echo "s2349 ok"
