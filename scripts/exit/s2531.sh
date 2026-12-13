#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2531 exit test: the Swift monitor's Always allow button, confirmation and Settings > Approvals
# are in place and the feature is in features.toml (the Swift tests run in the swift-clients suite).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q '^\[feature.standing-approval\]' clients/features.toml
awk '/^\[feature.approve-protected\]/{a=NR} /^\[feature.standing-approval\]/{s=NR} END{exit !(a && s && s>a)}' clients/features.toml
grep -q 'func setStandingApproval' clients/swift/Sources/MonitorCore/StandingApproval.swift
grep -q 'func clearStandingApproval' clients/swift/Sources/MonitorCore/StandingApproval.swift
grep -q 'Settings > Approvals' clients/swift/Sources/MonitorCore/StandingApproval.swift
grep -q 'detail:\\(task):always-allow' clients/swift/Sources/MonitorUI/Components.swift
grep -q 'settings:approvals:\\(grant.project):off' clients/swift/Sources/MonitorUI/Components.swift
grep -q 'section("Approvals"' clients/swift/Sources/MonitorUI/SettingsPage.swift
grep -q 'StandingNotice' clients/swift/Sources/MonitorUI/Pages.swift
echo "s2531 passed"
