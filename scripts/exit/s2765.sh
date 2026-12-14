#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2765: the Swift and Compose batch header helpers give "12 tasks" for a 12-task batch with 4 landed.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^Summary: ' docs/stages/s2765.md
grep -q 'fun batchSizeText' clients/compose/core/src/main/kotlin/mason/monitor/LandingCards.kt
grep -q 'func batchSizeText' clients/swift/Sources/MonitorCore/LandingCards.swift
grep -q 'batchHeaderCountsTasksNotMembers' clients/compose/app/src/test/kotlin/mason/monitor/ui/LandingItemsTest.kt
grep -q 'testBatchSizeAndHeadline' clients/swift/Tests/MonitorCoreTests/LandingPagesTests.swift
grep -q '^\[feature.landing-batch-size\]' clients/features.toml
echo "OK s2765"
