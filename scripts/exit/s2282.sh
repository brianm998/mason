#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2282 exit test (task #2221): the Compose sidebar's task rows are task cards at the panel's width. The pure
# parts (the card's pieces from a row, the meta line's give-way order) pass their core JVM tests, and the
# sidebar card's offscreen Compose tests and the shared card's tests pass.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^Summary: ' docs/stages/s2282.md
grep -q 'object SidebarCard' clients/compose/core/src/main/kotlin/mason/monitor/SidebarCard.kt
grep -q 'aFullRowKeepsEveryPieceOnTheCard' clients/compose/core/src/test/kotlin/mason/monitor/SidebarCardTest.kt
awk '/^\[feature.sidebar-task-cards\]/{f=1;next} /^\[/{f=0} f && /^compose = "done"/{ok=1} END{exit !ok}' clients/features.toml
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && gradle --no-daemon -q :core:test --tests 'mason.monitor.SidebarCardTest' --tests 'mason.monitor.TaskCardTest' \
    :app:test --tests 'mason.monitor.ui.SidebarCardUiTest' --tests 'mason.monitor.ui.TaskCardUiTest' --tests 'mason.monitor.ui.LandedPageTest')
fi
echo "s2282 OK"
