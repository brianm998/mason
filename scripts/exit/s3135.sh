#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s3135 exit test: both monitors show conflict badges, the difficult chip and the batch plan note (#2827).
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'ConflictPlan.badges' clients/swift/Sources/MonitorUI/Pages.swift
grep -q 'ConflictPlan.badges' clients/compose/app/src/main/kotlin/mason/monitor/ui/LandingCardsUi.kt
grep -q '^\[feature.landing-conflict-plan\]' clients/features.toml
if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  swift test --package-path clients/swift --filter ConflictPlan
fi
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && gradle --no-daemon -q :core:test --tests 'mason.monitor.ConflictPlanTest')
fi
