#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2370: the iPhone landscape split layout type exists and is wired into the phone tabs.
set -euo pipefail
cd "$(dirname "$0")/../.."
S=clients/swift/Sources
grep -q 'enum PhoneLandscape' $S/MonitorCore/PhoneLandscape.swift
grep -q 'selectInSplit' $S/MonitorCore/PhoneTabs.swift
grep -q 'PhoneLandscape.shape' $S/MonitorUI/PhoneTabs.swift
echo "s2370 ok"
