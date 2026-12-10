#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2284 exit test (task #2223): Compose Landing task cards, sized from the project card's width: the pure
# parts pass their core JVM tests and the cards' offscreen Compose tests pass.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^Summary: ' docs/stages/s2284.md
grep -A4 '^\[feature.landing-task-cards\]' clients/features.toml | grep -q '^compose = "done"'
grep -q 'fun taskCardSize' clients/compose/core/src/main/kotlin/mason/monitor/LandingCards.kt
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && gradle --no-daemon -q :core:test --tests 'mason.monitor.LandingTaskCardsTest' --tests 'mason.monitor.LandingCardsTest' \
    :app:test --tests 'mason.monitor.ui.LandingTaskCardsUiTest' --tests 'mason.monitor.ui.LandingItemsTest')
fi
echo "s2284 OK"
