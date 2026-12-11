#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2341 exit test: the pairing polish markers are in the sources.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
S=clients/swift/Sources
grep -q 'oneTimeCode' $S/MonitorPhone/PairingViews.swift
grep -q 'lastGood' $S/MonitorCore/Remote.swift
grep -q 'countdownText' $S/MonitorUI/DevicesSection.swift
grep -q 'grouped' $S/MonitorUI/DevicesSection.swift
grep -q 'countdownText' clients/compose/app/src/main/kotlin/mason/monitor/ui/Devices.kt
grep -q 'grouped' clients/compose/app/src/main/kotlin/mason/monitor/ui/Devices.kt
grep -q "Can't reach" $S/MonitorCore/Remote.swift
bash scripts/check-spdx.sh
echo "s2341 ok"
