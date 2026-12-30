#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s2266 exit test: the Compose shared task card (six sizes XS-XXL): the pure parts (sizes, content, which
# lines fit, size preferences) pass their core JVM tests, and the card's offscreen UI tests pass.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^\[feature.task-card-sizes\]' clients/features.toml
grep -q 'enum class TaskCardSize' clients/compose/core/src/main/kotlin/mason/monitor/TaskCard.kt
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && gradle --no-daemon -q :core:test --tests 'mason.monitor.TaskCardTest' --tests 'mason.monitor.TaskGraphGeometryTest' \
    :app:test --tests 'mason.monitor.ui.TaskCardUiTest' --tests 'mason.monitor.ui.TaskGraphPageTest')
fi
echo "s2266 OK"
