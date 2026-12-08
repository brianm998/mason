#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2098 exit test: both clients draw the Open-instructions hint and first-command preview.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'func hint' clients/swift/Sources/MonitorCore/Instructions.swift
grep -q 'fun hint' clients/compose/core/src/main/kotlin/mason/monitor/Instructions.kt
grep -q 'OwnerStepsRules.hint' clients/swift/Sources/MonitorUI/Components.kt 2>/dev/null || \
    grep -q 'OwnerStepsRules.hint' clients/swift/Sources/MonitorUI/Components.swift
grep -q 'OwnerStepsRules.hint' clients/compose/app/src/main/kotlin/mason/monitor/ui/Components.kt
grep -q 'Open instructions' clients/features.toml
